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

    contentItem: Rectangle {
        implicitWidth: bar.orientation === Qt.Vertical ? (bar.expanded ? 6 : 4) : 36
        implicitHeight: bar.orientation === Qt.Horizontal ? (bar.expanded ? 6 : 4) : 36
        radius: bar.expanded ? 3 : 2
        color: bar.pressed ? Theme.textSecondary : (bar.hovered ? Theme.borderStrong : Theme.textMuted)
        opacity: bar.needed ? (bar.pressed ? 0.95 : ((bar.active || bar.hovered) ? 0.85 : 0.32)) : 0.0

        Behavior on implicitWidth { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
        Behavior on implicitHeight { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
        Behavior on radius { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
        Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
    }

    background: Rectangle {
        color: "transparent"
    }
}
