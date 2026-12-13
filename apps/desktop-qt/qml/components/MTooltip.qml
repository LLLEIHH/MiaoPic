pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

ToolTip {
    id: tip

    delay: 380
    timeout: 3200
    topPadding: 5
    bottomPadding: 5
    leftPadding: 9
    rightPadding: 9

    enter: Transition {
        NumberAnimation { property: "opacity"; from: 0.0; to: 1.0; duration: Theme.animMicro; easing.type: Easing.OutCubic }
    }
    exit: Transition {
        NumberAnimation { property: "opacity"; from: 1.0; to: 0.0; duration: 85; easing.type: Easing.OutQuad }
    }

    contentItem: MText {
        text: tip.text
        fontSize: Theme.fontSizeXs
        color: Theme.textPrimary
    }

    background: Rectangle {
        radius: Theme.radiusXs
        color: Theme.bgPopover
        border.width: 1
        border.color: Theme.borderHud

        // 轻柔顶部内高光
        Rectangle {
            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 1 }
            height: 1
            radius: Theme.radiusXs
            color: Theme.highlightTop
            opacity: Theme.isDark ? 0.45 : 0.75
        }
    }
}
