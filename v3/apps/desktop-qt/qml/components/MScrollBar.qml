pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

ScrollBar {
    id: bar

    readonly property bool needed: bar.size > 0.0 && bar.size < 0.999

    implicitWidth: bar.orientation === Qt.Vertical ? 6 : 200
    implicitHeight: bar.orientation === Qt.Horizontal ? 6 : 200
    padding: 1
    policy: ScrollBar.AsNeeded
    visible: bar.needed
    enabled: bar.needed

    contentItem: Rectangle {
        implicitWidth: bar.orientation === Qt.Vertical ? 4 : 36
        implicitHeight: bar.orientation === Qt.Horizontal ? 4 : 36
        radius: 2
        color: bar.pressed ? Theme.textSecondary : (bar.hovered ? Theme.borderStrong : Theme.textMuted)
        opacity: bar.needed ? ((bar.active || bar.hovered || bar.pressed) ? 0.85 : 0.35) : 0.0

        Behavior on opacity {
            NumberAnimation { duration: 140 }
        }
    }

    background: Rectangle {
        color: "transparent"
    }
}
