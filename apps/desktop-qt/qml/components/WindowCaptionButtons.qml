// WindowCaptionButtons.qml — Windows 11 无边框窗口统一矢量窗控三键（供主窗口 TopSearchHud 与独立 BoardWindow 复用）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Row {
    id: capRow

    property int buttonWidth: 32
    property int buttonHeight: 30
    property int iconSize: 14
    property bool maximized: false
    property bool maxHovered: false

    readonly property Item minButton: minBtn
    readonly property Item maxButton: maxBtn
    readonly property Item closeButton: closeBtn

    signal minimizeRequested()
    signal toggleMaximizeRequested()
    signal closeRequested()

    spacing: 2

    component WinCaptionBtn: Rectangle {
        id: capBtn
        property string iconName: ""
        property bool danger: false
        property bool externalHover: false
        signal triggered()

        readonly property bool isHot: capBtn.externalHover || capMouse.containsMouse

        width: capRow.buttonWidth
        height: capRow.buttonHeight
        radius: Theme.radiusSm
        color: capBtn.isHot
            ? (capBtn.danger ? Theme.closeHover : (capMouse.pressed ? Theme.bgPressed : Theme.bgHover))
            : "transparent"
        Behavior on color { ColorAnimation { duration: 90 } }

        MIcon {
            anchors.centerIn: parent
            name: capBtn.iconName
            size: capRow.iconSize
            color: capBtn.isHot ? (capBtn.danger ? Theme.textOnAccent : Theme.textPrimary) : Theme.textSecondary
        }
        MouseArea {
            id: capMouse
            anchors.fill: parent
            hoverEnabled: true
            onClicked: capBtn.triggered()
        }
    }

    WinCaptionBtn {
        id: minBtn
        iconName: "win-min"
        onTriggered: capRow.minimizeRequested()
    }
    WinCaptionBtn {
        id: maxBtn
        iconName: capRow.maximized ? "win-restore" : "win-max"
        externalHover: capRow.maxHovered
        onTriggered: capRow.toggleMaximizeRequested()
    }
    WinCaptionBtn {
        id: closeBtn
        iconName: "close"
        danger: true
        onTriggered: capRow.closeRequested()
    }
}
