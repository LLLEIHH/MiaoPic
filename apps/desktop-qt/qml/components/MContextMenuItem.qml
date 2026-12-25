pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

MenuItem {
    id: itemDel

    property bool danger: false
    property bool accent: false
    property bool checkedIndicator: false
    property string shortcutHint: ""
    property string leadingIconName: ""
    property int leadingIconSize: 14
    property bool reserveLeadingIconSpace: true
    readonly property string effectiveLeadingIconName: itemDel.leadingIconName.length > 0
        ? itemDel.leadingIconName
        : (itemDel.subMenu !== null ? itemDel.subMenu.icon.name : itemDel.icon.name)
    readonly property real leadingOffset: (itemDel.reserveLeadingIconSpace || itemDel.effectiveLeadingIconName.length > 0)
        ? (itemDel.leadingIconSize + 7)
        : 0
    readonly property bool showCheckedMark: itemDel.checkedIndicator && itemDel.subMenu === null
    readonly property real naturalWidth: Math.ceil(
        11 + itemDel.leadingOffset + labelText.implicitWidth
        + (itemDel.showCheckedMark ? 20 : 0)
        + (hintText.visible ? (16 + hintText.implicitWidth) : 0)
        + (itemDel.subMenu !== null ? 34 : 12)
    )

    hoverEnabled: true
    implicitWidth: Math.max(120, itemDel.naturalWidth)
    implicitHeight: visible ? 32 : 0
    height: visible ? implicitHeight : 0
    padding: 0

    onHoveredChanged: {
        if (itemDel.hovered) {
            const parentMenu = itemDel.menu as MContextMenu
            if (parentMenu) {
                parentMenu.handleItemHovered(itemDel)
            }
        }
    }

    HoverHandler {
        cursorShape: itemDel.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
    }

    background: Rectangle {
        radius: Theme.radiusXs
        color: {
            if (!itemDel.enabled) return "transparent"
            if (itemDel.down) {
                if (itemDel.danger) return Theme.dangerHover
                if (itemDel.accent) return Theme.accentRing
                return Theme.bgPressed
            }
            if (!itemDel.highlighted) return "transparent"
            if (itemDel.danger) return Theme.dangerSoft
            if (itemDel.accent) return Theme.accentSoft
            return Theme.bgHover
        }
        Behavior on color { ColorAnimation { duration: Theme.animInstant } }
    }

    arrow: Item {
        x: itemDel.width - width - 8
        y: (itemDel.height - height) * 0.5
        width: 14
        height: 14
        visible: itemDel.subMenu !== null

        Loader {
            anchors.centerIn: parent
            active: itemDel.subMenu !== null
            sourceComponent: MIcon {
                name: "chevron-right"
                size: 12
                color: itemDel.enabled ? Theme.textSecondary : Theme.textMuted
            }
        }
    }

    contentItem: Item {
        anchors.fill: parent

        Loader {
            active: itemDel.effectiveLeadingIconName.length > 0
            anchors.left: parent.left
            anchors.leftMargin: 11
            anchors.verticalCenter: parent.verticalCenter
            sourceComponent: MIcon {
                name: itemDel.effectiveLeadingIconName
                size: itemDel.leadingIconSize
                opacity: itemDel.enabled ? 1.0 : 0.42
                color: {
                    if (!itemDel.enabled) return Theme.textMuted
                    if (itemDel.danger) return Theme.statusError
                    if (itemDel.accent) return Theme.accentText
                    return itemDel.highlighted ? Theme.textPrimary : Theme.textSecondary
                }
            }
        }

        MText {
            id: labelText
            anchors.left: parent.left
            anchors.leftMargin: 11 + itemDel.leadingOffset
            anchors.right: checkMarkLoader.active ? checkMarkLoader.left : (hintText.visible ? hintText.left : parent.right)
            anchors.rightMargin: itemDel.subMenu !== null ? 30 : (checkMarkLoader.active || hintText.visible ? 8 : 11)
            anchors.verticalCenter: parent.verticalCenter
            text: itemDel.text
            color: {
                if (!itemDel.enabled) return Theme.textMuted
                if (itemDel.danger) return Theme.statusError
                if (itemDel.accent) return Theme.accentText
                return itemDel.highlighted ? Theme.textPrimary : Theme.textBody
            }
            fontSize: Theme.fontSizeSm
            fontWeight: itemDel.accent ? Theme.weightEmphasis : Theme.weightRegular
            elideRight: true
        }

        Loader {
            id: checkMarkLoader
            active: itemDel.showCheckedMark
            anchors.right: hintText.visible ? hintText.left : parent.right
            anchors.rightMargin: hintText.visible ? 8 : 11
            anchors.verticalCenter: parent.verticalCenter
            sourceComponent: MIcon {
                name: "check"
                size: 12
                color: itemDel.enabled ? Theme.accentText : Theme.textMuted
            }
        }

        MText {
            id: hintText
            visible: itemDel.shortcutHint.length > 0 && itemDel.subMenu === null
            anchors.right: parent.right
            anchors.rightMargin: 11
            anchors.verticalCenter: parent.verticalCenter
            text: itemDel.shortcutHint
            color: Theme.textMuted
            fontFamily: Theme.fontMono
            tabularNums: true
            fontSize: Theme.fontSize2xs
            fontWeight: Theme.weightRegular
        }
    }
}
