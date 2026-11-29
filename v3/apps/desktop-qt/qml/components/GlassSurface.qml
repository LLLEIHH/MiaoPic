// GlassSurface.qml — Monolith Glass 双主题高穿透真磨砂基座（Qt 6.8 MultiEffect 120fps）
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

    // 动态计算自身在 backdropSource 坐标系中的精确采样区域（支持任意层级嵌套）
    readonly property rect captureRect: {
        const _trigger = root.x + root.y + root.width + root.height
            + (root.parent ? (root.parent.x + root.parent.y + root.parent.width + root.parent.height) : 0)
            + (root.backdropSource ? (root.backdropSource.x + root.backdropSource.y + root.backdropSource.width + root.backdropSource.height) : 0)
        if (_trigger !== _trigger || !root.backdropSource || root.width <= 1 || root.height <= 1) {
            return Qt.rect(0, 0, 1, 1)
        }
        const origin = root.mapToItem(root.backdropSource, 0, 0)
        return Qt.rect(origin.x, origin.y, root.width, root.height)
    }

    readonly property bool blurActive: root.enableBackdropBlur
        && root.backdropSource !== null
        && root.visible
        && root.opacity > 0.01
        && root.width > 1
        && root.height > 1

    // 1. 柔和外投影（24px 外扩缓冲区防止阴影被边界裁切）
    Item {
        visible: root.enableShadow && root.width > 1 && root.height > 1
        anchors.fill: parent
        anchors.margins: -24
        z: -1

        Item {
            id: shadowSourceBox
            anchors.fill: parent
            visible: false
            layer.enabled: true

            Rectangle {
                anchors.fill: parent
                anchors.margins: 24
                radius: root.cornerRadius
                color: root.tintColor
            }
        }

        MultiEffect {
            anchors.fill: parent
            source: shadowSourceBox
            shadowEnabled: true
            shadowBlur: Theme.isDark ? 0.85 : 0.65
            shadowVerticalOffset: Theme.isDark ? 12 : 8
            shadowHorizontalOffset: 0
            shadowColor: Theme.shadowHudColor
        }
    }

    // 2. 裁切后的高穿透真磨砂玻璃层
    Item {
        anchors.fill: parent
        clip: true

        ShaderEffectSource {
            id: backdropCapture
            anchors.fill: parent
            sourceItem: root.blurActive ? root.backdropSource : null
            live: root.blurActive
            hideSource: false
            sourceRect: root.captureRect
            visible: false
        }

        Rectangle {
            id: glassMask
            anchors.fill: parent
            radius: root.cornerRadius
            color: Theme.textOnAccent
            visible: false
            layer.enabled: true
        }

        MultiEffect {
            visible: root.blurActive
            anchors.fill: parent
            source: backdropCapture
            blurEnabled: true
            blurMax: Theme.glassBlurMax
            blur: Theme.glassBlurStrength
            saturation: Theme.glassSaturation
            maskEnabled: true
            maskSource: glassMask
        }

        // 玻璃着色层 + 1px 外描边（切换主题丝滑过渡，零布局抖动）
        Rectangle {
            anchors.fill: parent
            radius: root.cornerRadius
            color: root.tintColor
            border.width: 1
            border.color: root.borderColor

            Behavior on color { ColorAnimation { duration: Theme.animNormal } }
            Behavior on border.color { ColorAnimation { duration: Theme.animNormal } }
        }

        // 顶部 1px 镜面内高光线（亮室浅色下提升纯净通透感，暗房深色下刻画精致边缘）
        Rectangle {
            visible: root.enableHighlight
            anchors.top: parent.top
            anchors.topMargin: 1
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: Math.max(4, root.cornerRadius * 0.6)
            anchors.rightMargin: Math.max(4, root.cornerRadius * 0.6)
            height: 1
            color: Theme.highlightTop

            Behavior on color { ColorAnimation { duration: Theme.animNormal } }
        }
    }
}
