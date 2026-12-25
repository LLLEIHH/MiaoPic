pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

ScrollBar {
    id: bar

    readonly property bool needed: bar.size > 0.0 && bar.size < 0.999
    readonly property bool expanded: bar.hovered || bar.pressed

    implicitWidth: bar.orientation === Qt.Vertical ? 8 : 200
    implicitHeight: bar.orientation === Qt.Horizontal ? 8 : 200
    padding: 1
    policy: ScrollBar.AsNeeded
    visible: bar.needed
    enabled: bar.needed

    contentItem: Item {
        implicitWidth: bar.orientation === Qt.Vertical ? 6 : 36
        implicitHeight: bar.orientation === Qt.Horizontal ? 6 : 36

        Rectangle {
            anchors.centerIn: parent
            width: bar.orientation === Qt.Vertical ? (bar.expanded ? 6 : 4) : parent.width
            height: bar.orientation === Qt.Horizontal ? (bar.expanded ? 6 : 4) : parent.height
            radius: Math.round(Math.min(width, height) * 0.5)
            color: bar.pressed ? Theme.textSecondary : (bar.hovered ? Theme.borderStrong : Theme.textMuted)
            opacity: bar.needed ? (bar.pressed ? 0.95 : ((bar.active || bar.hovered) ? 0.85 : 0.34)) : 0.0

            Behavior on width { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
            Behavior on height { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
            Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
        }
    }

    background: Rectangle {
        color: "transparent"
    }
}
