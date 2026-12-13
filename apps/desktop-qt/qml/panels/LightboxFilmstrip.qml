pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Rectangle {
    id: stripRoot

    property bool mounted: false
    property bool open: false
    property int currentIndex: 0
    property int totalCount: 0
    property bool standaloneMode: false
    property var standaloneMeta: null

    readonly property bool hovered: stripHover.hovered

    signal selectIndex(int index)

    visible: opacity > 0.01
    opacity: stripRoot.open ? 1.0 : 0.0
    height: stripRoot.open ? 66 : 0
    radius: Theme.radiusMd
    color: Theme.bgChrome
    border.width: 1
    border.color: Theme.borderSubtle
    clip: true

    Behavior on opacity { NumberAnimation { duration: 150 } }
    Behavior on height { NumberAnimation { duration: 150; easing.type: Easing.OutCubic } }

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

        delegate: Rectangle {
            id: cell
            required property int index
            readonly property var meta: stripRoot.standaloneMode
                ? (stripRoot.standaloneMeta || ({}))
                : LibraryController.assetAt(cell.index)
            readonly property bool isCurrent: stripRoot.standaloneMode
                ? (cell.index === 0)
                : (cell.index === stripRoot.currentIndex)

            width: 54
            height: 54
            radius: Theme.radiusXs
            color: Theme.bgElevated
            border.width: cell.isCurrent ? 2 : 1
            border.color: cell.isCurrent ? Theme.accent : (cellMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle)
            clip: true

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
                    return u + (u.indexOf("?") >= 0 ? "&" : "?") + "tier=speed&bucket=384&prio=med"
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
