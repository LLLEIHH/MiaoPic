// MToast.qml — Atelier 悬浮胶囊通知条（顺滑微抬进场 + 呼吸状态点）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: toast

    property string message: ""
    property string tone: "info"   // info | ok | warn | error
    property int triggerSeq: 0
    property bool shown: false
    property real maxWidth: 0

    onTriggerSeqChanged: {
        if (toast.message.length > 0) {
            toast.shown = true
            hideTimer.interval = (toast.tone === "error" || toast.tone === "warn" || toast.tone === "warning") ? 4500 : 2600
            hideTimer.restart()
        }
    }

    implicitWidth: toast.maxWidth > 0 ? Math.min(pillBox.implicitWidth, toast.maxWidth) : pillBox.implicitWidth
    implicitHeight: pillBox.implicitHeight
    visible: opacity > 0.01
    opacity: toast.shown ? 1.0 : 0.0
    scale: toast.shown ? 1.0 : 0.96
    transform: Translate {
        y: toast.shown ? 0 : -10
        Behavior on y { NumberAnimation { duration: toast.shown ? Theme.animFast : Theme.animExit; easing.type: Easing.OutQuart } }
    }

    Accessible.role: Accessible.AlertMessage
    Accessible.name: toast.message

    Behavior on opacity { NumberAnimation { duration: toast.shown ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }
    Behavior on scale { NumberAnimation { duration: toast.shown ? Theme.animFast : Theme.animExit; easing.type: Easing.OutQuart } }

    Timer {
        id: hideTimer
        interval: 2600
        repeat: false
        onTriggered: if (!toastMouse.containsMouse) toast.shown = false
    }

    GlassSurface {
        id: pillBox
        anchors.fill: parent
        implicitWidth: toastRow.implicitWidth + 28
        implicitHeight: 36
        enableBackdropBlur: false
        tintColor: Theme.bgPopover
        borderColor: Theme.borderHud
        cornerRadius: Math.round(implicitHeight * 0.5)
        enableShadow: true
        enableHighlight: true
        shadowOffsetY: Theme.isDark ? 8.0 : 6.0
        shadowBlur: Theme.isDark ? 18.0 : 14.0

        MouseArea {
            id: toastMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onEntered: hideTimer.stop()
            onExited: if (toast.shown) hideTimer.restart()
            onClicked: toast.shown = false
        }

        RowLayout {
            id: toastRow
            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 14; rightMargin: 14 }
            spacing: 8

            Item {
                id: dotWrap
                Layout.alignment: Qt.AlignVCenter
                implicitWidth: 10
                implicitHeight: 10

                readonly property color dotToneColor: {
                    if (toast.tone === "ok" || toast.tone === "success") return Theme.statusOk
                    if (toast.tone === "warn" || toast.tone === "warning") return Theme.statusBusy
                    if (toast.tone === "error") return Theme.statusError
                    return Theme.accent
                }

                Rectangle {
                    anchors.centerIn: parent
                    width: 10; height: 10; radius: 5
                    color: dotWrap.dotToneColor
                    opacity: 0.26
                }

                Rectangle {
                    anchors.centerIn: parent
                    width: 6; height: 6; radius: 3
                    color: dotWrap.dotToneColor
                }
            }

            MText {
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                text: toast.message
                color: Theme.textPrimary
                fontSize: Theme.fontSizeSm
                fontWeight: Theme.weightEmphasis
                elideRight: true
            }
        }
    }
}
