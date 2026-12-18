pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: pill

    property string label: ""
    property string prefix: ""
    property bool removable: false
    property bool active: false
    property color dotColor: "transparent"

    signal clicked()
    signal removed()

    implicitWidth: pillRow.implicitWidth + 14
    implicitHeight: 22
    radius: Theme.radiusXs
    color: pill.active ? Theme.accentSoft : (pillMouse.pressed ? Theme.bgPressed : (pillMouse.containsMouse ? Theme.bgHover : Theme.bgChip))
    border.width: 1
    border.color: pill.active ? Theme.accentRing : (pillMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle)
    scale: pillMouse.pressed ? 0.97 : 1.0

    Behavior on color { ColorAnimation { duration: Theme.animMicro } }
    Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
    Behavior on scale { NumberAnimation { duration: 95; easing.type: Easing.OutCubic } }

    MouseArea {
        id: pillMouse
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: pill.clicked()
    }

    RowLayout {
        id: pillRow
        anchors { horizontalCenter: parent.horizontalCenter; top: parent.top; bottom: parent.bottom }
        spacing: 5

        Rectangle {
            visible: pill.dotColor.a > 0
            Layout.alignment: Qt.AlignVCenter
            implicitWidth: 7
            implicitHeight: 7
            radius: 4
            color: pill.dotColor
        }

        MText {
            visible: pill.prefix.length > 0
            Layout.alignment: Qt.AlignVCenter
            text: pill.prefix
            color: Theme.textMuted
            fontSize: Theme.fontSizeXs
        }

        MText {
            Layout.alignment: Qt.AlignVCenter
            text: pill.label
            color: pill.active ? Theme.accentText : Theme.textBody
            fontSize: Theme.fontSizeXs
            fontWeight: pill.active ? Theme.weightEmphasis : Theme.weightRegular
        }

        MText {
            visible: pill.removable
            Layout.alignment: Qt.AlignVCenter
            text: "×"
            color: removeMouse.containsMouse ? Theme.textPrimary : Theme.textMuted
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightRegular

            MouseArea {
                id: removeMouse
                anchors.fill: parent
                anchors.margins: -3
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: (mouse) => {
                    mouse.accepted = true
                    pill.removed()
                }
            }
        }
    }
}
