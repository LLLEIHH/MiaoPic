pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

ToolTip {
    id: tip

    delay: 420
    timeout: 3200
    padding: 6
    leftPadding: 8
    rightPadding: 8

    contentItem: MText {
        text: tip.text
        fontSize: Theme.fontSizeXs
        color: Theme.textPrimary
    }

    background: Rectangle {
        radius: Theme.radiusXs
        color: Theme.bgPopover
        border.width: 1
        border.color: Theme.borderStrong
    }
}
