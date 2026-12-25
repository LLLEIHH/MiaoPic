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
    property bool interactive: true
    property bool monospace: false
    property bool tabularNums: false
    property bool elideRight: false
    property real maxLabelWidth: 0
    property color dotColor: "transparent"

    signal clicked()
    signal removed()

    readonly property bool hoverable: pill.interactive && pill.enabled

    implicitWidth: pillRow.implicitWidth + 16
    implicitHeight: 22
    radius: Math.round(height * 0.5)
    opacity: pill.enabled ? 1.0 : Theme.disabledOpacity
    color: pill.active
        ? Theme.accentSoft
        : (pill.hoverable && pillMouse.pressed ? Theme.bgPressed : (pill.hoverable && pillMouse.containsMouse ? Theme.bgHover : Theme.bgChip))
    border.width: 0
    scale: (pill.hoverable && pillMouse.pressed) ? 0.97 : 1.0

    Accessible.role: pill.interactive ? Accessible.Button : Accessible.StaticText
    Accessible.name: (pill.prefix.length > 0 ? (pill.prefix + " ") : "") + pill.label

    Behavior on opacity { NumberAnimation { duration: Theme.animMicro } }
    Behavior on color { ColorAnimation { duration: Theme.animMicro } }
    Behavior on scale { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }

    MouseArea {
        id: pillMouse
        anchors.fill: parent
        enabled: pill.hoverable
        hoverEnabled: pill.hoverable
        cursorShape: pill.hoverable ? Qt.PointingHandCursor : Qt.ArrowCursor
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
            radius: Math.round(height * 0.5)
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
            Layout.maximumWidth: pill.maxLabelWidth > 0 ? pill.maxLabelWidth : Number.POSITIVE_INFINITY
            text: pill.label
            color: pill.active ? Theme.accentText : Theme.textBody
            fontFamily: pill.monospace ? Theme.fontMono : Theme.fontSans
            tabularNums: pill.tabularNums || pill.monospace
            fontSize: Theme.fontSizeXs
            fontWeight: pill.active ? Theme.weightEmphasis : Theme.weightRegular
            elideRight: pill.elideRight || pill.maxLabelWidth > 0
        }

        Item {
            visible: pill.removable
            Layout.alignment: Qt.AlignVCenter
            implicitWidth: 14
            implicitHeight: 14

            MIcon {
                anchors.centerIn: parent
                name: "close"
                size: 10
                color: removeMouse.containsMouse ? Theme.textPrimary : Theme.textMuted
            }

            MouseArea {
                id: removeMouse
                anchors.fill: parent
                anchors.margins: -3
                enabled: pill.enabled
                hoverEnabled: true
                cursorShape: pill.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                onClicked: (mouse) => {
                    mouse.accepted = true
                    pill.removed()
                }
            }
        }
    }
}
