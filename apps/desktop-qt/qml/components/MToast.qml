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
            hideTimer.restart()
        }
    }

    implicitWidth: toast.maxWidth > 0 ? Math.min(pillBox.implicitWidth, toast.maxWidth) : pillBox.implicitWidth
    implicitHeight: pillBox.implicitHeight
    visible: opacity > 0.01
    opacity: toast.shown ? 1.0 : 0.0
    transform: Translate {
        y: toast.shown ? 0 : 8
        Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
    }

    Behavior on opacity {
        NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic }
    }

    Timer {
        id: hideTimer
        interval: 2400
        repeat: false
        onTriggered: toast.shown = false
    }

    GlassSurface {
        id: pillBox
        anchors.fill: parent
        implicitWidth: toastRow.implicitWidth + 24
        implicitHeight: 34
        enableBackdropBlur: false
        tintColor: Theme.bgPopover
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusSearch
        enableShadow: true
        enableHighlight: true

        RowLayout {
            id: toastRow
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 8

            Item {
                id: dotWrap
                Layout.alignment: Qt.AlignVCenter
                implicitWidth: 11
                implicitHeight: 11

                readonly property color dotToneColor: {
                    if (toast.tone === "ok" || toast.tone === "success") return Theme.statusOk
                    if (toast.tone === "warn" || toast.tone === "warning") return Theme.statusBusy
                    if (toast.tone === "error") return Theme.statusError
                    return Theme.accent
                }

                Rectangle {
                    anchors.centerIn: parent
                    width: 11
                    height: 11
                    radius: 5.5
                    color: dotWrap.dotToneColor
                    opacity: 0.24
                }

                Rectangle {
                    anchors.centerIn: parent
                    width: 7
                    height: 7
                    radius: 3.5
                    color: dotWrap.dotToneColor
                }
            }

            MText {
                Layout.fillWidth: true
                Layout.alignment: Qt.AlignVCenter
                text: toast.message
                color: Theme.textPrimary
                fontSize: Theme.fontSizeSm
                elideRight: true
            }
        }
    }
}
