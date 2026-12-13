pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

MenuSeparator {
    topPadding: 4
    bottomPadding: 4
    leftPadding: 8
    rightPadding: 8
    height: visible ? implicitHeight : 0
    contentItem: Rectangle {
        implicitHeight: 1
        color: Theme.borderDivider
    }
}
