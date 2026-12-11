// GlassSurface.qml — Monolith Glass 双主题高穿透真磨砂基座（Qt 6.8 MultiEffect + 解析式 SDF 阴影/圆角内高光）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Effects
import MiaoPic

Item {
    id: root

    property Item backdropSource: null
    property color tintColor: Theme.glassHud
    property color borderColor: Theme.borderHud
    property real cornerRadius: Theme.radiusDock
    property bool enableShadow: true
    property bool enableHighlight: true
    property bool enableBackdropBlur: true
    property bool liveBackdrop: true
    property int captureEpoch: 0

    function scheduleBackdropUpdate(): void {
        if (root.blurActive) {
            backdropCapture.scheduleUpdate()
        }
    }

    onBlurActiveChanged: if (root.blurActive && !root.liveBackdrop) backdropCapture.scheduleUpdate()
    onCaptureEpochChanged: if (root.blurActive && !root.liveBackdrop) backdropCapture.scheduleUpdate()
    onCaptureRectChanged: if (root.blurActive && !root.liveBackdrop) backdropCapture.scheduleUpdate()

    // 动态计算自身在 backdropSource 坐标系中的精确采样区域（支持任意层级嵌套）
    readonly property rect captureRect: {
        const _trigger = root.x + root.y + root.width + root.height + root.captureEpoch + (root.visible ? 1 : 0)
            + (root.parent ? (root.parent.x + root.parent.y + root.parent.width + root.parent.height) : 0)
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
        ? Qt.rgba(root.tintColor.r, root.tintColor.g, root.tintColor.b, Math.max(root.tintColor.a, 0.94))
        : root.tintColor

    // 1. 解析式纯外部双层 SDF 阴影（零离屏 FBO、零动态宽度偏移伪影、绝不污染玻璃内部底色）
    ShaderEffect {
        id: shadowEffect
        visible: root.enableShadow && root.width > 1 && root.height > 1
        readonly property real pad: 28.0
        anchors.fill: parent
        anchors.margins: -pad
        z: -1

        readonly property real boxWidth: root.width
        readonly property real boxHeight: root.height
        readonly property real cornerRadius: root.cornerRadius
        readonly property real ambientOffsetY: Theme.isDark ? 6.0 : 4.0
        readonly property real ambientBlur: Theme.isDark ? 15.0 : 12.0
        readonly property color contactColor: Theme.shadowContactColor
        readonly property color ambientColor: Theme.shadowHudColor

        fragmentShader: "qrc:/qt/qml/MiaoPic/shaders/glass_shadow.frag.qsb"
    }

    // 2. 裁切后的高穿透真磨砂玻璃层 + 连续圆角外描边与顶部内高光
    Item {
        anchors.fill: parent
        clip: true

        ShaderEffectSource {
            id: backdropCapture
            anchors.fill: parent
            sourceItem: root.blurActive ? root.backdropSource : null
            // 高速滚动/拖拽滑块期间冻结实时重绘采样；右键菜单等静态浮层使用 liveBackdrop: false 单帧抓拍，
            // 并按 0.5× 边长采样供高斯模糊消费，直接削减 75% 模糊显存与填充率开销
            live: root.blurActive && root.liveBackdrop && !AppShellController.galleryFastScrolling
            hideSource: false
            sourceRect: root.captureRect
            textureSize: Qt.size(Math.max(1, Math.round(root.width * 0.5)), Math.max(1, Math.round(root.height * 0.5)))
            visible: false
        }

        Rectangle {
            id: glassMask
            anchors.fill: parent
            radius: root.cornerRadius
            color: "#FFFFFF"
            antialiasing: true
            visible: false
            layer.enabled: root.blurActive
            // 掩码仅需单通道 Alpha，相比默认 RGBA8 削减 75% FBO 显存与带宽
            layer.format: ShaderEffectSource.Alpha
            layer.smooth: true
        }

        MultiEffect {
            visible: root.blurActive
            anchors.fill: parent
            source: root.blurActive ? backdropCapture : null
            autoPaddingEnabled: false
            blurEnabled: true
            blurMax: Theme.glassBlurMax
            blur: Theme.glassBlurStrength
            saturation: Theme.glassSaturation
            maskEnabled: true
            maskSource: root.blurActive ? glassMask : null
            maskThresholdMin: 0.5
            maskSpreadAtMin: 0.5
        }

        // 单层纯净玻璃着色底（无双重叠底发白，丝滑双主题过渡）
        Rectangle {
            anchors.fill: parent
            radius: root.cornerRadius
            color: root.effectiveTintColor
            antialiasing: true

            Behavior on color { ColorAnimation { duration: Theme.animNormal } }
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
