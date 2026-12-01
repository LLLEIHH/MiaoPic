pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: modal

    property bool open: false
    property string title: ""
    property int dialogWidth: 440
    default property alias bodyContent: bodyContainer.data

    signal closed()

    anchors.fill: parent
    visible: modal.open
    z: 80

    // 背景半透明遮罩（点击关闭）
    Rectangle {
        anchors.fill: parent
        color: Theme.overlayScrim

        MouseArea {
            anchors.fill: parent
            onClicked: modal.closed()
        }
    }

    // 居中模态卡片
    Rectangle {
        anchors.centerIn: parent
        width: Math.min(modal.dialogWidth, parent.width - 36)
        height: Math.min(dialogCol.implicitHeight + 28, parent.height - 48)
        radius: Theme.radiusInspector
        color: Theme.bgPopover
        border.width: 1
        border.color: Theme.borderHud

        Rectangle {
            anchors.top: parent.top
            anchors.topMargin: 1
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 10
            anchors.rightMargin: 10
            height: 1
            color: Theme.highlightTop
        }

        // 拦截点击防止穿透关闭
        MouseArea {
            anchors.fill: parent
        }

        ColumnLayout {
            id: dialogCol
            anchors.fill: parent
            anchors.margins: 14
            spacing: Theme.spacingMd

            RowLayout {
                Layout.fillWidth: true

                MText {
                    Layout.fillWidth: true
                    text: modal.title
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeLg
                    fontWeight: Theme.weightEmphasis
                    elideRight: true
                }

                MIconButton {
                    iconText: "✕"
                    tooltipText: "关闭 (Esc)"
                    buttonSize: 24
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
                spacing: Theme.spacingSm
            }
        }
    }
}
