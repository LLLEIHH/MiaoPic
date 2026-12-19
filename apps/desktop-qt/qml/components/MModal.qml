pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: modal

    property bool open: false
    property bool _appeared: false
    readonly property bool visualOpen: modal.open && modal._appeared
    property string title: ""
    property int dialogWidth: 440
    default property alias bodyContent: bodyContainer.data
    property alias headerActions: headerActionSlot.data

    signal closed()

    Component.onCompleted: Qt.callLater(() => { modal._appeared = true })

    anchors.fill: parent
    visible: modal.open || scrimRect.opacity > 0.01
    enabled: modal.open
    z: 80

    // 背景半透明遮罩（点击关闭；关闭动效期立即放行底层事件）
    Rectangle {
        id: scrimRect
        anchors.fill: parent
        color: Theme.overlayScrim
        opacity: modal.visualOpen ? 1.0 : 0.0
        Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }

        MouseArea {
            anchors.fill: parent
            enabled: modal.open
            hoverEnabled: true
            onClicked: modal.closed()
            onWheel: (wheel) => { wheel.accepted = true }
        }
    }

    // 居中模态卡片（与 GlassSurface 统一解析式 SDF 阴影、连续圆角描边与镜面内高光）
    Item {
        id: modalCard
        anchors.centerIn: parent
        width: Math.min(modal.dialogWidth, parent.width - 36)
        height: Math.min(dialogCol.implicitHeight + 40, parent.height - 48)
        opacity: modal.visualOpen ? 1.0 : 0.0
        scale: modal.visualOpen ? 1.0 : 0.965
        Behavior on opacity { NumberAnimation { duration: Theme.animModal; easing.type: Easing.OutCubic } }
        Behavior on scale { NumberAnimation { duration: Theme.animModal; easing.type: Easing.OutCubic } }

        GlassSurface {
            anchors.fill: parent
            enableBackdropBlur: false
            tintColor: Theme.bgPopover
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusInspector
            enableShadow: true
            enableHighlight: true
            shadowOffsetY: Theme.isDark ? 9.0 : 7.0
            shadowBlur: Theme.isDark ? 20.0 : 16.0
        }

        // 拦截点击、悬停与滚轮事件，防止穿透至底层画廊/白板
        MouseArea {
            anchors.fill: parent
            enabled: modal.open
            hoverEnabled: true
            onWheel: (wheel) => { wheel.accepted = true }
        }

        ColumnLayout {
            id: dialogCol
            anchors.fill: parent
            anchors.margins: 20
            spacing: 14

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                MText {
                    Layout.fillWidth: true
                    text: modal.title
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeLg
                    fontWeight: Theme.weightEmphasis
                    elideRight: true
                }

                RowLayout {
                    id: headerActionSlot
                    spacing: 4
                    visible: children.length > 0
                }

                MIconButton {
                    iconText: "✕"
                    tooltipText: "关闭 (Esc)"
                    buttonSize: 28
                    iconSize: 16
                    onClicked: modal.closed()
                }
            }

            Rectangle {
                Layout.fillWidth: true
                implicitHeight: 1
                color: Theme.borderDivider
            }

            ColumnLayout {
                id: bodyContainer
                Layout.fillWidth: true
                spacing: 12
            }
        }
    }
}
