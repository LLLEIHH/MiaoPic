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

    onTriggerSeqChanged: {
        if (toast.message.length > 0) {
            toast.shown = true
            hideTimer.restart()
        }
    }

    implicitWidth: pillBox.implicitWidth
    implicitHeight: pillBox.implicitHeight
    visible: opacity > 0.01
    opacity: toast.shown ? 1.0 : 0.0

    Behavior on opacity {
        NumberAnimation { duration: 160 }
    }

    Timer {
        id: hideTimer
        interval: 2400
        repeat: false
        onTriggered: toast.shown = false
    }

    Rectangle {
        id: pillBox
        implicitWidth: toastRow.implicitWidth + 24
        implicitHeight: 34
        radius: Theme.radiusSearch
        color: Theme.bgPopover
        border.width: 1
        border.color: Theme.borderHud

        Rectangle {
            anchors.top: parent.top
            anchors.topMargin: 1
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            height: 1
            color: Theme.highlightTop
        }

        RowLayout {
            id: toastRow
            anchors.centerIn: parent
            spacing: 8

            Rectangle {
                implicitWidth: 7
                implicitHeight: 7
                radius: 4
                color: {
                    if (toast.tone === "ok") return Theme.statusOk
                    if (toast.tone === "warn") return Theme.statusBusy
                    if (toast.tone === "error") return Theme.statusError
                    return Theme.accent
                }
            }

            MText {
                text: toast.message
                color: Theme.textPrimary
                fontSize: Theme.fontSizeSm
            }
        }
    }
}
