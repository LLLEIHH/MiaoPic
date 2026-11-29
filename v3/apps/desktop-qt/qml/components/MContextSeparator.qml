pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

MenuSeparator {
    padding: 3
    height: visible ? implicitHeight : 0
    contentItem: Rectangle {
        implicitHeight: 1
        color: Theme.borderDivider
    }
}
