// MModal.qml — Atelier 居中模态弹窗（流畅微抬+缩放动效 + 清晰标题分隔层级）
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
    property int dialogWidth: 448
    property int topPadding: 14
    property int bottomPadding: 18
    property int sidePadding: 20
    property int headerDividerGap: 10
    property int bodyTopGap: 12
    default property alias bodyContent: bodyContainer.data
    property alias headerActions: headerActionSlot.data

    signal closed()

    Component.onCompleted: Qt.callLater(() => { modal._appeared = true })

    anchors.fill: parent
    visible: modal.open || scrimRect.opacity > 0.01
    enabled: modal.open
    z: 80

    Accessible.role: Accessible.Dialog
    Accessible.name: modal.title

    Keys.onEscapePressed: (ev) => {
        if (modal.open) {
            modal.closed()
            ev.accepted = true
        }
    }

    Rectangle {
        id: scrimRect
        anchors.fill: parent
        color: Theme.overlayScrim
        opacity: modal.visualOpen ? 1.0 : 0.0
        Behavior on opacity { NumberAnimation { duration: modal.visualOpen ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }

        MouseArea {
            anchors.fill: parent
            enabled: modal.open
            hoverEnabled: true
            onClicked: modal.closed()
            onWheel: (wheel) => { wheel.accepted = true }
        }
    }

    Item {
        id: modalCard
        anchors.centerIn: parent
        width: Math.min(modal.dialogWidth, parent.width - 36)
        height: Math.min(dialogCol.implicitHeight + modal.topPadding + modal.bottomPadding, parent.height - 48)
        opacity: modal.visualOpen ? 1.0 : 0.0
        scale: modal.visualOpen ? 1.0 : 0.965
        transform: Translate {
            y: modal.visualOpen ? 0 : 10
            Behavior on y { NumberAnimation { duration: modal.visualOpen ? Theme.animModal : Theme.animExit; easing.type: Easing.OutQuart } }
        }
        Behavior on opacity { NumberAnimation { duration: modal.visualOpen ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }
        Behavior on scale { NumberAnimation { duration: modal.visualOpen ? Theme.animModal : Theme.animExit; easing.type: Easing.OutQuart } }

        GlassSurface {
            anchors.fill: parent
            enableBackdropBlur: false
            tintColor: Theme.bgPopover
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusInspector
            enableShadow: true
            enableHighlight: true
            shadowOffsetY: Theme.isDark ? 12.0 : 9.0
            shadowBlur: Theme.isDark ? 24.0 : 20.0
        }

        MouseArea {
            anchors.fill: parent
            enabled: modal.open
            hoverEnabled: true
            onWheel: (wheel) => { wheel.accepted = true }
        }

        ColumnLayout {
            id: dialogCol
            anchors {
                fill: parent
                topMargin: modal.topPadding
                bottomMargin: modal.bottomPadding
                leftMargin: modal.sidePadding
                rightMargin: modal.sidePadding
            }
            spacing: 0

            RowLayout {
                id: headerRow
                objectName: "modalHeaderRow"
                Layout.fillWidth: true
                Layout.fillHeight: false
                Layout.preferredHeight: 26
                Layout.maximumHeight: 26
                spacing: 8

                MText {
                    objectName: "modalTitleText"
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignVCenter
                    text: modal.title
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeLg
                    fontWeight: Theme.weightEmphasis
                    elideRight: true
                }

                RowLayout {
                    id: headerActionSlot
                    Layout.alignment: Qt.AlignVCenter
                    spacing: 4
                    visible: children.length > 0
                }

                MIconButton {
                    Layout.alignment: Qt.AlignVCenter
                    iconName: "close"
                    circular: true
                    tooltipText: "关闭 (Esc)"
                    buttonSize: 26
                    iconSize: 13
                    onClicked: modal.closed()
                }
            }

            Rectangle {
                objectName: "modalHeaderDivider"
                Layout.fillWidth: true
                Layout.topMargin: modal.headerDividerGap
                Layout.bottomMargin: modal.bodyTopGap
                implicitHeight: 1
                color: Theme.borderDivider
            }

            ColumnLayout {
                id: bodyContainer
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 12
            }
        }
    }
}
