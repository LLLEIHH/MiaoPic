pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Item {
    id: stripRoot

    property bool mounted: false
    property bool open: false
    property int currentIndex: 0
    property int totalCount: 0
    property bool standaloneMode: false
    property var standaloneMeta: null
    property var customItems: null

    readonly property bool hovered: stripHover.hovered

    signal selectIndex(int index)

    visible: opacity > 0.01
    enabled: stripRoot.open
    opacity: stripRoot.open ? 1.0 : 0.0
    implicitHeight: stripRoot.open ? 66 : 0
    height: implicitHeight

    Behavior on opacity { NumberAnimation { duration: stripRoot.open ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }
    Behavior on implicitHeight { NumberAnimation { duration: stripRoot.open ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic } }

    GlassSurface {
        anchors.fill: parent
        enableBackdropBlur: false
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusMd
        enableShadow: true
        enableHighlight: true
        shadowOffsetY: Theme.isDark ? 5.0 : 4.0
        shadowBlur: Theme.isDark ? 14.0 : 11.0
    }

    onCurrentIndexChanged: {
        if (stripRoot.open && stripRoot.currentIndex >= 0 && stripRoot.currentIndex < stripRoot.totalCount) {
            stripList.positionViewAtIndex(stripRoot.currentIndex, ListView.Center)
        }
    }
    onOpenChanged: {
        if (stripRoot.open && stripRoot.currentIndex >= 0 && stripRoot.currentIndex < stripRoot.totalCount) {
            stripList.positionViewAtIndex(stripRoot.currentIndex, ListView.Center)
        }
    }

    HoverHandler { id: stripHover }

    ListView {
        id: stripList
        anchors.fill: parent
        anchors.margins: 6
        orientation: ListView.Horizontal
        spacing: 6
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        model: stripRoot.mounted ? stripRoot.totalCount : 0

        WheelHandler {
            acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
            onWheel: (ev) => {
                const delta = ev.angleDelta.x !== 0 ? ev.angleDelta.x : ev.angleDelta.y
                const maxX = Math.max(0, stripList.contentWidth - stripList.width)
                stripList.contentX = Math.max(0, Math.min(maxX, stripList.contentX - delta * 0.6))
                ev.accepted = true
            }
        }

        delegate: Rectangle {
            id: cell
            required property int index
            readonly property var meta: (stripRoot.customItems !== null && stripRoot.customItems !== undefined && stripRoot.customItems.length > 0)
                ? ((cell.index >= 0 && cell.index < stripRoot.customItems.length) ? stripRoot.customItems[cell.index] : ({}))
                : (stripRoot.standaloneMode
                    ? (stripRoot.standaloneMeta || ({}))
                    : LibraryController.assetAt(cell.index))
            readonly property bool isCurrent: stripRoot.standaloneMode
                ? (cell.index === 0)
                : (cell.index === stripRoot.currentIndex)

            width: 54
            height: 54
            radius: Theme.radiusXs
            color: Theme.bgElevated
            border.width: cell.isCurrent ? 2 : 1
            border.color: cell.isCurrent ? Theme.accent : (cellMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle)
            scale: cellMouse.pressed ? 0.94 : 1.0
            clip: true
            Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
            Behavior on scale { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }

            Image {
                anchors.fill: parent
                anchors.margins: cell.isCurrent ? 2 : 1
                asynchronous: true
                cache: false
                smooth: true
                mipmap: false
                sourceSize: Qt.size(108, 108)
                fillMode: Image.PreserveAspectCrop
                source: {
                    if (!stripRoot.mounted || !cell.meta || !cell.meta.thumbUrl) return ""
                    const u = String(cell.meta.thumbUrl)
                    return u + (u.indexOf("?") >= 0 ? "&" : "?") + "edge=128&prio=med"
                }
            }

            MouseArea {
                id: cellMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: stripRoot.selectIndex(cell.index)
            }
        }
    }
}
