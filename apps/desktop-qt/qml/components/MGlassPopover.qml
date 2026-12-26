// MGlassPopover.qml — 通用磨砂玻璃动画弹出卡片（含进出场位移/淡入、点击拦截与悬停过渡桥）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: popRoot

    property bool open: false
    property Item backdropSource: null
    property int captureEpoch: 0
    property int popoverWidth: 220
    property int contentMargins: 10
    property int contentSpacing: 6
    property real cornerRadius: Theme.radiusSearch
    property int hoverBridgeHeight: 10
    property color tintColor: Theme.glassPopover
    property bool enableBackdropBlur: true
    property int internalEpoch: 0

    default property alias content: bodyCol.data

    Component.onCompleted: if (popRoot.open) popRoot.internalEpoch += 1
    onOpenChanged: {
        if (popRoot.open) {
            popRoot.internalEpoch += 1
            openSettleTimer.restart()
        } else {
            openSettleTimer.stop()
        }
    }
    onWidthChanged: if (popRoot.open) popRoot.internalEpoch += 1
    onHeightChanged: if (popRoot.open) popRoot.internalEpoch += 1

    Timer {
        id: openSettleTimer
        interval: Theme.animFast + 20
        repeat: false
        onTriggered: if (popRoot.open) popRoot.internalEpoch += 1
    }

    Connections {
        target: AppShellController
        function onThemeChanged(): void { if (popRoot.open) popRoot.internalEpoch += 1 }
        function onAccentPresetChanged(): void { if (popRoot.open) popRoot.internalEpoch += 1 }
    }

    implicitWidth: popRoot.popoverWidth
    implicitHeight: card.implicitHeight + popRoot.hoverBridgeHeight
    width: implicitWidth
    height: implicitHeight
    visible: popRoot.open || card.opacity > 0.01

    Item {
        id: card
        anchors.horizontalCenter: parent.horizontalCenter
        y: 0
        opacity: popRoot.open ? 1 : 0
        scale: popRoot.open ? 1.0 : 0.975
        enabled: popRoot.open
        implicitWidth: popRoot.popoverWidth
        implicitHeight: bodyCol.implicitHeight + popRoot.contentMargins * 2
        width: implicitWidth
        height: implicitHeight

        // 改用 GPU Translate 变换驱动进出场位移，避免逐帧修改布局 y 触发 GlassSurface 重复重算 captureRect
        transform: Translate {
            y: popRoot.open ? 0 : 7
            Behavior on y { NumberAnimation { duration: popRoot.open ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }
        }
        Behavior on opacity { NumberAnimation { duration: popRoot.open ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }
        Behavior on scale { NumberAnimation { duration: popRoot.open ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }

        GlassSurface {
            anchors.fill: parent
            enableBackdropBlur: popRoot.enableBackdropBlur
            backdropSource: popRoot.backdropSource
            liveBackdrop: false
            captureEpoch: popRoot.captureEpoch + popRoot.internalEpoch
            tintColor: popRoot.tintColor
            luminosityOpacity: Theme.glassPopoverLuminosity
            borderColor: Theme.borderHud
            cornerRadius: popRoot.cornerRadius
            enableShadow: true
            enableHighlight: true
            shadowOffsetY: Theme.isDark ? 5.0 : 4.0
            shadowBlur: Theme.isDark ? 14.0 : 11.0
        }

        MouseArea {
            anchors.fill: parent
            enabled: popRoot.open
            acceptedButtons: Qt.AllButtons
        }

        ColumnLayout {
            id: bodyCol
            anchors { left: parent.left; right: parent.right; top: parent.top; margins: popRoot.contentMargins }
            spacing: popRoot.contentSpacing
        }
    }
}
