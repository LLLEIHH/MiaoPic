pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

MenuItem {
    id: itemDel

    property bool danger: false
    property bool accent: false
    property string shortcutHint: ""
    readonly property real naturalWidth: Math.ceil(
        11 + labelText.implicitWidth
        + (hintText.visible ? (16 + hintText.implicitWidth) : 0)
        + (itemDel.subMenu !== null ? 24 : 11)
    )

    implicitWidth: Math.max(120, itemDel.naturalWidth)
    implicitHeight: visible ? 32 : 0
    height: visible ? implicitHeight : 0
    padding: 0

    background: Rectangle {
        radius: Theme.radiusXs
        color: (itemDel.highlighted && itemDel.enabled) ? Theme.bgHover : "transparent"
    }

    arrow: Item {
        x: itemDel.width - width - 8
        y: (itemDel.height - height) * 0.5
        width: 14
        height: 14
        visible: itemDel.subMenu !== null

        MIcon {
            anchors.centerIn: parent
            name: "chevron-right"
            size: 12
            color: itemDel.enabled ? Theme.textSecondary : Theme.textMuted
        }
    }

    contentItem: Item {
        anchors.fill: parent

        MText {
            id: labelText
            anchors.left: parent.left
            anchors.leftMargin: 11
            anchors.right: hintText.visible ? hintText.left : parent.right
            anchors.rightMargin: itemDel.subMenu !== null ? 24 : 11
            anchors.verticalCenter: parent.verticalCenter
            text: itemDel.text
            color: {
                if (!itemDel.enabled) return Theme.textMuted
                if (itemDel.danger) return Theme.statusError
                if (itemDel.accent) return Theme.accent
                return Theme.textBody
            }
            fontSize: Theme.fontSizeMd
            fontWeight: itemDel.accent ? Theme.weightEmphasis : Theme.weightRegular
            elideRight: true
        }

        MText {
            id: hintText
            visible: itemDel.shortcutHint.length > 0 && itemDel.subMenu === null
            anchors.right: parent.right
            anchors.rightMargin: 11
            anchors.verticalCenter: parent.verticalCenter
            text: itemDel.shortcutHint
            color: Theme.textMuted
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightRegular
        }
    }
}
