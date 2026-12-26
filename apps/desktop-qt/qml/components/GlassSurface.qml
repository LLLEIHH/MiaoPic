// GlassSurface.qml — 统一 Fluent 亚克力磨砂基座（~10px 纯净高斯柔焦 + Luminosity 亮度均衡 + 哑光微粒 + 解析式 SDF 阴影/内高光）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Effects
import MiaoPic

Item {
    id: root

    property Item backdropSource: null
    property color tintColor: Theme.glassHud
    property bool adaptiveContentTint: false
    property color contentTintColor: tintColor
    property real contentBackdropOpacity: 1.0
    property color borderColor: Theme.borderHud
    property real cornerRadius: Theme.radiusDock
    property bool enableShadow: true
    property bool enableHighlight: true
    property bool enableBackdropBlur: true
    property real shadowOffsetY: Theme.isDark ? 4.5 : 3.5
    property real shadowBlur: Theme.isDark ? 12.0 : 10.0
    property int blurMax: Theme.glassBlurMax
    property real blurStrength: Theme.glassBlurStrength
    property real blurMultiplier: Theme.glassBlurMultiplier
    property real backdropCaptureScale: Theme.glassCaptureScale
    property real backdropPadding: Theme.glassCapturePadding
    property real luminosityOpacity: Theme.glassLuminosity
    property real noiseOpacity: Theme.glassNoiseOpacity
    property bool liveBackdrop: true
    property int captureEpoch: 0
    property bool throttleActive: false
    property bool freezeBackdrop: false
    property int throttleIntervalMs: 110

    function scheduleBackdropUpdate(): void {
        if (blurPipelineLoader.item) blurPipelineLoader.item.scheduleCapture()
    }

    function requestStaticCapture(): void {
        if (root.blurActive && !root.liveBackdrop) {
            staticCaptureTimer.restart()
        }
    }

    function computeCaptureMetrics(): var {
        if (!root.backdropSource || root.width <= 1 || root.height <= 1) {
            return {
                rect: Qt.rect(0, 0, 1, 1),
                uvRect: Qt.vector4d(0, 0, 1, 1),
                w: 1,
                h: 1
            }
        }
        const origin = root.mapToItem(root.backdropSource, 0, 0)
        const bw = Math.max(1, root.backdropSource.width)
        const bh = Math.max(1, root.backdropSource.height)
        const ox = origin.x
        const oy = origin.y
        const rw = root.width
        const rh = root.height
        const pad = Math.max(0, root.backdropPadding)

        // 在 backdropSource 合法边界内自动外扩柔焦留白，悬浮控件四周零拉丝黑边，贴边控件零越界透明边
        const capX0 = Math.max(0, Math.min(bw - 1, ox - pad))
        const capY0 = Math.max(0, Math.min(bh - 1, oy - pad))
        const capX1 = Math.max(capX0 + 1, Math.min(bw, ox + rw + pad))
        const capY1 = Math.max(capY0 + 1, Math.min(bh, oy + rh + pad))
        const capW = Math.max(1, capX1 - capX0)
        const capH = Math.max(1, capY1 - capY0)

        return {
            rect: Qt.rect(capX0, capY0, capW, capH),
            uvRect: Qt.vector4d((ox - capX0) / capW, (oy - capY0) / capH, rw / capW, rh / capH),
            w: capW,
            h: capH
        }
    }

    Timer {
        id: staticCaptureTimer
        interval: 0
        repeat: false
        onTriggered: if (root.blurActive && !root.liveBackdrop) root.scheduleBackdropUpdate()
    }

    Timer {
        id: themeSettleCaptureTimer
        interval: Theme.animNormal + 30
        repeat: false
        onTriggered: if (root.blurActive && !root.liveBackdrop) root.scheduleBackdropUpdate()
    }

    Timer {
        id: scrollThrottleTimer
        interval: Math.max(33, root.throttleIntervalMs)
        repeat: true
        running: root.blurActive && root.liveBackdrop && root.throttleActive && !root.freezeBackdrop && !AppShellController.galleryFastScrolling
        onTriggered: root.scheduleBackdropUpdate()
    }

    Connections {
        target: AppShellController
        function onThemeChanged(): void {
            if (root.blurActive && !root.liveBackdrop) {
                staticCaptureTimer.restart()
                themeSettleCaptureTimer.restart()
            }
        }
        function onAccentPresetChanged(): void {
            if (root.blurActive && !root.liveBackdrop) {
                staticCaptureTimer.restart()
                themeSettleCaptureTimer.restart()
            }
        }
        function onGalleryFastScrollingChanged(): void {
            if (!AppShellController.galleryFastScrolling && root.blurActive) {
                if (root.liveBackdrop) root.scheduleBackdropUpdate()
                else staticCaptureTimer.restart()
            }
        }
    }

    Component.onCompleted: {
        if (root.width > 1 && root.height > 1) {
            root.latchedWidth = root.width
            root.latchedHeight = root.height
            const m = root.computeCaptureMetrics()
            root.latchedCaptureRect = m.rect
            root.latchedUvRect = m.uvRect
            root.latchedCaptureWidth = m.w
            root.latchedCaptureHeight = m.h
        }
        root.requestStaticCapture()
    }
    onBlurActiveChanged: root.requestStaticCapture()
    onCaptureEpochChanged: root.requestStaticCapture()
    onCaptureRectChanged: root.requestStaticCapture()
    onThrottleActiveChanged: {
        if (!root.throttleActive && !root.freezeBackdrop && root.blurActive && root.liveBackdrop && !AppShellController.galleryFastScrolling) {
            root.scheduleBackdropUpdate()
        }
    }
    onFreezeBackdropChanged: {
        if (!root.freezeBackdrop && root.blurActive && !AppShellController.galleryFastScrolling) {
            if (root.liveBackdrop) Qt.callLater(() => root.scheduleBackdropUpdate())
            else root.requestStaticCapture()
        }
    }

    // 追踪最多 4 层祖先节点几何（含 Loader / ModalFrame / HUD 容器），确保任一祖先位移动画时采样区实时重算
    readonly property Item anc1: root.parent
    readonly property Item anc2: anc1 ? anc1.parent : null
    readonly property Item anc3: anc2 ? anc2.parent : null
    readonly property Item anc4: anc3 ? anc3.parent : null

    property rect latchedCaptureRect: Qt.rect(0, 0, 1, 1)
    property vector4d latchedUvRect: Qt.vector4d(0, 0, 1, 1)
    property real latchedCaptureWidth: 1
    property real latchedCaptureHeight: 1
    property real latchedWidth: 1
    property real latchedHeight: 1

    // 动态计算自身在 backdropSource 坐标系中的精确安全外扩采样区域（过渡冻结期间短路断开每帧重算）
    readonly property var captureMetrics: {
        if (root.freezeBackdrop) {
            return {
                frozen: true,
                rect: Qt.rect(0, 0, 1, 1),
                uvRect: Qt.vector4d(0, 0, 1, 1),
                w: 1,
                h: 1
            }
        }
        const _trigger = root.x + root.y + root.width + root.height + root.captureEpoch + root.backdropPadding + (root.visible ? 1 : 0)
            + (root.anc1 ? (root.anc1.x + root.anc1.y + root.anc1.width + root.anc1.height) : 0)
            + (root.anc2 ? (root.anc2.x + root.anc2.y + root.anc2.width + root.anc2.height) : 0)
            + (root.anc3 ? (root.anc3.x + root.anc3.y + root.anc3.width + root.anc3.height) : 0)
            + (root.anc4 ? (root.anc4.x + root.anc4.y + root.anc4.width + root.anc4.height) : 0)
            + (root.backdropSource ? (root.backdropSource.x + root.backdropSource.y + root.backdropSource.width + root.backdropSource.height) : 0)
        if (_trigger !== _trigger || !root.backdropSource || root.width <= 1 || root.height <= 1) {
            return {
                frozen: false,
                rect: Qt.rect(0, 0, 1, 1),
                uvRect: Qt.vector4d(0, 0, 1, 1),
                w: 1,
                h: 1
            }
        }
        const m = root.computeCaptureMetrics()
        return {
            frozen: false,
            rect: m.rect,
            uvRect: m.uvRect,
            w: m.w,
            h: m.h
        }
    }

    readonly property rect captureRect: (captureMetrics && !captureMetrics.frozen) ? captureMetrics.rect : latchedCaptureRect

    Binding {
        target: root
        property: "latchedCaptureRect"
        value: root.captureMetrics ? root.captureMetrics.rect : Qt.rect(0, 0, 1, 1)
        when: !root.freezeBackdrop && root.captureMetrics && !root.captureMetrics.frozen
        restoreMode: Binding.RestoreNone
    }
    Binding {
        target: root
        property: "latchedUvRect"
        value: root.captureMetrics ? root.captureMetrics.uvRect : Qt.vector4d(0, 0, 1, 1)
        when: !root.freezeBackdrop && root.captureMetrics && !root.captureMetrics.frozen
        restoreMode: Binding.RestoreNone
    }
    Binding {
        target: root
        property: "latchedCaptureWidth"
        value: root.captureMetrics ? root.captureMetrics.w : 1
        when: !root.freezeBackdrop && root.captureMetrics && !root.captureMetrics.frozen
        restoreMode: Binding.RestoreNone
    }
    Binding {
        target: root
        property: "latchedCaptureHeight"
        value: root.captureMetrics ? root.captureMetrics.h : 1
        when: !root.freezeBackdrop && root.captureMetrics && !root.captureMetrics.frozen
        restoreMode: Binding.RestoreNone
    }
    Binding {
        target: root
        property: "latchedWidth"
        value: root.width
        when: !root.freezeBackdrop
        restoreMode: Binding.RestoreNone
    }
    Binding {
        target: root
        property: "latchedHeight"
        value: root.height
        when: !root.freezeBackdrop
        restoreMode: Binding.RestoreNone
    }

    readonly property bool blurActive: root.enableBackdropBlur
        && AppShellController.glassBlurEnabled
        && root.backdropSource !== null
        && root.visible
        && root.opacity > 0.01
        && root.width > 1
        && root.height > 1

    readonly property color effectiveTintColor: (!AppShellController.glassBlurEnabled && root.enableBackdropBlur)
        ? Qt.rgba(root.tintColor.r, root.tintColor.g, root.tintColor.b, Math.max(root.tintColor.a, 0.97))
        : root.tintColor
    readonly property color effectiveContentTintColor: (!AppShellController.glassBlurEnabled && root.enableBackdropBlur)
        ? root.effectiveTintColor
        : root.contentTintColor

    property color animatedTintColor: root.effectiveTintColor
    Behavior on animatedTintColor { ColorAnimation { duration: Theme.animNormal } }
    property color animatedContentTintColor: root.effectiveContentTintColor
    Behavior on animatedContentTintColor { ColorAnimation { duration: Theme.animNormal } }

    // 1. 解析式纯外部双层 SDF 阴影（零离屏 FBO、零动态宽度偏移伪影、绝不污染玻璃内部底色）
    ShaderEffect {
        id: shadowEffect
        visible: root.enableShadow && root.width > 1 && root.height > 1
        readonly property real pad: Math.max(28.0, Math.ceil(root.shadowOffsetY + root.shadowBlur * 1.45))
        anchors.fill: parent
        anchors.margins: -pad
        z: -1

        readonly property real boxWidth: root.width
        readonly property real boxHeight: root.height
        readonly property real cornerRadius: root.cornerRadius
        readonly property real ambientOffsetY: root.shadowOffsetY
        readonly property real ambientBlur: root.shadowBlur
        readonly property color contactColor: Theme.shadowContactColor
        readonly property color ambientColor: Theme.shadowHudColor

        fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/glass_shadow.frag.qsb"
    }

    // 2. 统一 Fluent 亚克力磨砂合成层 + 连续圆角外描边与顶部内高光
    Item {
        anchors.fill: parent
        clip: true

        // 懒加载统一亚克力管线：禁用模糊、无背景源或不可见时零离屏 FBO 开销
        Loader {
            id: blurPipelineLoader
            anchors.fill: parent
            active: root.blurActive
            onLoaded: root.requestStaticCapture()
            sourceComponent: Component {
                Item {
                    id: pipelineRoot
                    anchors.fill: parent

                    readonly property bool liveCapture: root.blurActive
                        && root.liveBackdrop
                        && !root.freezeBackdrop
                        && !AppShellController.galleryFastScrolling
                        && !root.throttleActive
                    readonly property real captureScale: Math.max(0.25, Math.min(1.0, root.backdropCaptureScale))
                    readonly property int texW: Math.max(1, Math.round((root.latchedCaptureWidth > 1 ? root.latchedCaptureWidth : root.width) * captureScale))
                    readonly property int texH: Math.max(1, Math.round((root.latchedCaptureHeight > 1 ? root.latchedCaptureHeight : root.height) * captureScale))

                    function scheduleCapture(): void {
                        backdropCapture.scheduleUpdate()
                        acrylicBlurSource.scheduleUpdate()
                        if (!pipelineRoot.liveCapture) {
                            acrylicRelayTimer.restart()
                            acrylicSettleRelayTimer.restart()
                        }
                    }

                    // 静态抓拍模式（liveBackdrop: false）下接力捕获 MultiEffect 渲染完成的柔焦结果
                    Timer {
                        id: acrylicRelayTimer
                        interval: 16
                        repeat: false
                        onTriggered: if (root.blurActive) acrylicBlurSource.scheduleUpdate()
                    }
                    Timer {
                        id: acrylicSettleRelayTimer
                        interval: 48
                        repeat: false
                        onTriggered: if (root.blurActive) acrylicBlurSource.scheduleUpdate()
                    }

                    // 阶段 A：按 0.5× 纹理尺寸抓拍带安全外扩留白的背景区域（各向同性 1:1 匹配下游高斯金字塔）
                    ShaderEffectSource {
                        id: backdropCapture
                        objectName: "backdropCaptureSource"
                        x: 0
                        y: 0
                        width: pipelineRoot.texW
                        height: pipelineRoot.texH
                        sourceItem: root.backdropSource
                        live: pipelineRoot.liveCapture
                        hideSource: false
                        smooth: true
                        sourceRect: root.latchedCaptureRect
                        textureSize: Qt.size(pipelineRoot.texW, pipelineRoot.texH)
                        visible: false
                    }

                    // 阶段 B：纯净各向同性高斯柔焦（在 0.5× 尺寸下同步缩放 blurMax=32，等效屏幕 ~10px 丝滑模糊且削减 75% FBO 带宽）
                    MultiEffect {
                        id: blurEffect
                        x: 0
                        y: 0
                        width: pipelineRoot.texW
                        height: pipelineRoot.texH
                        source: backdropCapture
                        autoPaddingEnabled: false
                        blurEnabled: true
                        blurMax: Math.max(16, Math.round(root.blurMax * pipelineRoot.captureScale))
                        blur: root.blurStrength
                        blurMultiplier: root.blurMultiplier
                        saturation: Theme.glassSaturation
                    }

                    // 阶段 C：包装柔焦 FBO 供统一亚克力着色器单 Pass 合成（免除独立圆角掩码 FBO）
                    ShaderEffectSource {
                        id: acrylicBlurSource
                        anchors.fill: parent
                        sourceItem: blurEffect
                        hideSource: true
                        live: pipelineRoot.liveCapture
                        smooth: true
                        textureSize: Qt.size(pipelineRoot.texW, pipelineRoot.texH)
                        visible: false
                    }

                    // 阶段 D：统一 Fluent 亚克力单 Pass 合成（SDF 圆角裁切 + Luminosity 亮度均衡 + 着色层 + TPDF 细磨砂微粒）
                    ShaderEffect {
                        id: acrylicComposite
                        anchors.fill: parent
                        visible: root.width > 1 && root.height > 1

                        readonly property var blurSource: acrylicBlurSource
                        readonly property real itemWidth: root.width
                        readonly property real itemHeight: root.height
                        readonly property real cornerRadius: root.cornerRadius
                        readonly property real darkMode: Theme.isDark ? 1.0 : 0.0
                        readonly property real adaptiveMode: root.adaptiveContentTint ? 1.0 : 0.0
                        readonly property real contentBackdropOpacity: root.contentBackdropOpacity
                        readonly property real luminosityOpacity: root.luminosityOpacity
                        readonly property real noiseOpacity: root.noiseOpacity
                        readonly property real vibrancy: Theme.glassVibrancy
                        readonly property vector4d uvRect: root.latchedUvRect
                        readonly property color emptyTintColor: root.animatedTintColor
                        readonly property color contentTintColor: root.animatedContentTintColor

                        fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/glass_acrylic.frag.qsb"
                    }
                }
            }
        }

        // 非模糊回退纯色着色底（关闭磨砂或无 backdropSource 如原生整窗穿透模式时生效，杜绝双重叠加）
        Rectangle {
            visible: !root.blurActive
            anchors.fill: parent
            radius: root.cornerRadius
            color: root.animatedTintColor
            antialiasing: true
        }

        // 连续圆角 1px 细腻外描边 + 顶部弧形镜面内高光（完全贴合圆角路径，无生硬直白条出头）
        ShaderEffect {
            anchors.fill: parent
            visible: root.width > 1 && root.height > 1

            readonly property real itemWidth: root.width
            readonly property real itemHeight: root.height
            readonly property real cornerRadius: root.cornerRadius
            readonly property real enableHighlight: root.enableHighlight ? 1.0 : 0.0
            readonly property color borderColor: root.borderColor
            readonly property color highlightTopColor: Theme.highlightTop
            readonly property color highlightBottomColor: Theme.highlightBottom

            fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/glass_rim.frag.qsb"
        }
    }
}
