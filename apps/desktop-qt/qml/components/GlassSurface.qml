// GlassSurface.qml — Monolith Glass 双主题高穿透真磨砂基座（Qt 6.8 MultiEffect + 解析式 SDF 阴影/圆角内高光）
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
            if (root.backdropSource) {
                const origin = root.mapToItem(root.backdropSource, 0, 0)
                root.latchedCaptureRect = Qt.rect(origin.x, origin.y, root.width, root.height)
            }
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
    property real latchedWidth: 1
    property real latchedHeight: 1

    Binding {
        target: root
        property: "latchedCaptureRect"
        value: root.captureRect
        when: !root.freezeBackdrop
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

    // 动态计算自身在 backdropSource 坐标系中的精确采样区域（支持任意层级嵌套；过渡冻结期间短路断开每帧重算）
    readonly property rect captureRect: {
        if (root.freezeBackdrop) {
            return Qt.rect(0, 0, 1, 1)
        }
        const _trigger = root.x + root.y + root.width + root.height + root.captureEpoch + (root.visible ? 1 : 0)
            + (root.anc1 ? (root.anc1.x + root.anc1.y + root.anc1.width + root.anc1.height) : 0)
            + (root.anc2 ? (root.anc2.x + root.anc2.y + root.anc2.width + root.anc2.height) : 0)
            + (root.anc3 ? (root.anc3.x + root.anc3.y + root.anc3.width + root.anc3.height) : 0)
            + (root.anc4 ? (root.anc4.x + root.anc4.y + root.anc4.width + root.anc4.height) : 0)
            + (root.backdropSource ? (root.backdropSource.x + root.backdropSource.y + root.backdropSource.width + root.backdropSource.height) : 0)
        if (_trigger !== _trigger || !root.backdropSource || root.width <= 1 || root.height <= 1) {
            return Qt.rect(0, 0, 1, 1)
        }
        const origin = root.mapToItem(root.backdropSource, 0, 0)
        return Qt.rect(origin.x, origin.y, root.width, root.height)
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
    readonly property bool useAdaptiveCompositor: root.adaptiveContentTint && root.blurActive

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

    // 2. 裁切后的高穿透真磨砂玻璃层 + 连续圆角外描边与顶部内高光
    Item {
        anchors.fill: parent
        clip: true

        // 懒加载背景模糊管线：禁用模糊、无背景源或不可见时完全不实例化 ShaderEffectSource / MultiEffect / 掩码 FBO（B#12）
        Loader {
            id: blurPipelineLoader
            anchors.fill: parent
            active: root.blurActive
            onLoaded: root.requestStaticCapture()
            sourceComponent: Component {
                Item {
                    anchors.fill: parent

                    function scheduleCapture(): void {
                        backdropCapture.scheduleUpdate()
                        if (adaptiveLoader.item) adaptiveLoader.item.scheduleUpdate()
                    }

                    ShaderEffectSource {
                        id: backdropCapture
                        objectName: "backdropCaptureSource"
                        anchors.fill: parent
                        sourceItem: root.backdropSource
                        // 高速滚动/拖拽滑块或布局退避动画期间完全冻结；常规滚轮滚动期切入节流抓拍（~16.7Hz），停滚立即刷新；
                        // 静态弹窗与浮层使用 liveBackdrop: false 单帧抓拍，按 0.5× 边长采样供高斯模糊消费
                        live: root.blurActive && root.liveBackdrop && !root.freezeBackdrop && !AppShellController.galleryFastScrolling && !root.throttleActive
                        hideSource: false
                        sourceRect: root.latchedCaptureRect
                        textureSize: {
                            const s = Math.max(0.15, Math.min(1.0, root.backdropCaptureScale))
                            const w = root.latchedWidth > 1 ? root.latchedWidth : root.width
                            const h = root.latchedHeight > 1 ? root.latchedHeight : root.height
                            return Qt.size(Math.max(1, Math.round(w * s)), Math.max(1, Math.round(h * s)))
                        }
                        visible: false
                    }

                    readonly property bool needCornerMask: root.cornerRadius > 0.5 && !root.adaptiveContentTint

                    // 仅圆角且未走解析式 SDF 自适应合成时实例化单通道 Alpha 掩码 FBO（顶栏直边彻底免除掩码 FBO）
                    Loader {
                        id: glassMaskLoader
                        anchors.fill: parent
                        active: needCornerMask
                        sourceComponent: Component {
                            Rectangle {
                                anchors.fill: parent
                                radius: root.cornerRadius
                                color: "#FFFFFF"
                                antialiasing: true
                                visible: false
                                layer.enabled: true
                                // 掩码仅需单通道 Alpha，相比默认 RGBA8 削减 75% FBO 显存与带宽
                                layer.format: ShaderEffectSource.Alpha
                                layer.smooth: true
                            }
                        }
                    }

                    // 自适应合成模式（顶栏等）下将 MultiEffect 缩放至 0.5× 并同步折半 blurMax，保持等效 64px 柔焦半径且削减 75% 模糊金字塔 FBO
                    MultiEffect {
                        id: blurEffect
                        x: 0
                        y: 0
                        width: root.adaptiveContentTint ? Math.max(1, Math.round(parent.width * 0.5)) : parent.width
                        height: root.adaptiveContentTint ? Math.max(1, Math.round(parent.height * 0.5)) : parent.height
                        source: backdropCapture
                        autoPaddingEnabled: false
                        blurEnabled: true
                        blurMax: root.adaptiveContentTint ? Math.max(8, Math.round(root.blurMax * 0.5)) : root.blurMax
                        blur: root.blurStrength
                        blurMultiplier: root.blurMultiplier
                        saturation: Theme.glassSaturation
                        maskEnabled: needCornerMask && glassMaskLoader.item !== null
                        maskSource: needCornerMask ? glassMaskLoader.item : null
                        maskThresholdMin: 0.5
                        maskSpreadAtMin: 0.5
                    }

                    // 内容感知自适应合成管线：仅在 adaptiveContentTint 开启时实例化，逐像素按模糊内容覆盖率提升透明度
                    Loader {
                        id: adaptiveLoader
                        anchors.fill: parent
                        active: root.adaptiveContentTint
                        onLoaded: if (!root.liveBackdrop) root.requestStaticCapture()
                        sourceComponent: Component {
                            Item {
                                anchors.fill: parent

                                function scheduleUpdate(): void {
                                    adaptiveBlurSource.scheduleUpdate()
                                }

                                ShaderEffectSource {
                                    id: adaptiveBlurSource
                                    anchors.fill: parent
                                    sourceItem: blurEffect
                                    hideSource: true
                                    live: root.blurActive && root.liveBackdrop && !root.freezeBackdrop && !root.throttleActive && !AppShellController.galleryFastScrolling
                                    smooth: true
                                    textureSize: {
                                        const s = Math.max(0.15, Math.min(0.5, root.backdropCaptureScale))
                                        const w = root.latchedWidth > 1 ? root.latchedWidth : root.width
                                        const h = root.latchedHeight > 1 ? root.latchedHeight : root.height
                                        return Qt.size(Math.max(1, Math.round(w * s)), Math.max(1, Math.round(h * s)))
                                    }
                                    visible: false
                                }

                                ShaderEffect {
                                    anchors.fill: parent
                                    visible: root.width > 1 && root.height > 1

                                    readonly property var blurSource: adaptiveBlurSource
                                    readonly property real itemWidth: root.width
                                    readonly property real itemHeight: root.height
                                    readonly property real cornerRadius: root.cornerRadius
                                    readonly property real contentBackdropOpacity: root.contentBackdropOpacity
                                    readonly property color emptyTintColor: root.animatedTintColor
                                    readonly property color contentTintColor: root.animatedContentTintColor

                                    fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/glass_adaptive_tint.frag.qsb"
                                }
                            }
                        }
                    }
                }
            }
        }

        // 单层纯净玻璃着色底（无双重叠底发白，丝滑双主题过渡；启用自适应合成管线时由着色器单 Pass 完成）
        Rectangle {
            visible: !root.useAdaptiveCompositor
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
