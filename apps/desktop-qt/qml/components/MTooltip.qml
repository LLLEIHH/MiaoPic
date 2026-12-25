// MTooltip.qml — Atelier 极简悬浮提示（轻盈缩放淡入）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

ToolTip {
    id: tip

    delay: 360
    timeout: 3200
    topPadding: 5
    bottomPadding: 5
    leftPadding: 9
    rightPadding: 9

    enter: Transition {
        ParallelAnimation {
            NumberAnimation { property: "opacity"; from: 0.0; to: 1.0; duration: Theme.animMicro; easing.type: Easing.OutCubic }
            NumberAnimation { property: "scale"; from: 0.94; to: 1.0; duration: Theme.animMicro; easing.type: Easing.OutCubic }
        }
    }
    exit: Transition {
        NumberAnimation { property: "opacity"; from: 1.0; to: 0.0; duration: Theme.animInstant; easing.type: Easing.OutQuad }
    }

    contentItem: MText {
        text: tip.text
        fontSize: Theme.fontSizeXs
        color: Theme.textPrimary
    }

    background: Rectangle {
        radius: Theme.radiusSm
        antialiasing: true
        color: Theme.bgPopover
        border.width: 1
        border.color: Theme.borderHud

        Rectangle {
            anchors { left: parent.left; right: parent.right; top: parent.top; leftMargin: 4; rightMargin: 4; topMargin: 1 }
            height: 1
            color: Theme.highlightTop
            opacity: Theme.isDark ? 0.35 : 0.75
        }
    }
}
