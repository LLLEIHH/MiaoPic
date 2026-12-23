// HueExplorerBar.qml — Atelier 雕塑感色相珠串悬浮胶囊（零多余文本标签，悬停微弹放大并指示色名）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: hueBar

    property bool open: true
    property bool _appeared: false
    readonly property bool visualOpen: hueBar.open && hueBar._appeared
    property Item backdropSource: null
    property bool scrollThrottled: false
    property bool backdropFrozen: false
    property string hoveredName: ""

    signal colorChosen(string colorToken)
    signal clearRequested()

    Component.onCompleted: Qt.callLater(() => { hueBar._appeared = true })

    implicitWidth: contentRow.implicitWidth + 24
    implicitHeight: 38
    height: 38
    opacity: hueBar.visualOpen ? 1.0 : 0.0
    scale: hueBar.visualOpen ? 1.0 : 0.96
    transform: Translate {
        y: hueBar.visualOpen ? 0 : -10
        Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutQuart } }
    }
    Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
    Behavior on scale { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutQuart } }

    GlassSurface {
        anchors.fill: parent
        backdropSource: hueBar.backdropSource
        throttleActive: hueBar.scrollThrottled
        freezeBackdrop: hueBar.backdropFrozen
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: 19
        enableShadow: true
        shadowOffsetY: Theme.isDark ? 7.0 : 5.0
        shadowBlur: Theme.isDark ? 16.0 : 12.0
    }

    RowLayout {
        id: contentRow
        anchors.centerIn: parent
        spacing: 10

        Row {
            spacing: 7
            Layout.alignment: Qt.AlignVCenter

            Repeater {
                model: SearchController.colorPresets
                delegate: Item {
                    id: swItem
                    required property var modelData
                    readonly property string cname: String(swItem.modelData.name || "")
                    readonly property string chex: String(swItem.modelData.hex || "")

                    width: 22; height: 22

                    Rectangle {
                        anchors.centerIn: parent
                        width: 18; height: 18; radius: 9
                        antialiasing: true
                        color: swItem.chex.length > 0 ? swItem.chex : Theme.accent
                        scale: swHover.pressed ? 0.90 : (swHover.containsMouse ? 1.24 : 1.0)
                        border.width: swHover.containsMouse ? 2 : 1
                        border.color: swHover.containsMouse ? Theme.textPrimary : Theme.borderSubtle
                        Behavior on scale { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutBack; easing.overshoot: 1.2 } }
                        Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
                    }

                    MouseArea {
                        id: swHover
                        anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                        onEntered: hueBar.hoveredName = swItem.cname
                        onExited: if (hueBar.hoveredName === swItem.cname) hueBar.hoveredName = ""
                        onClicked: hueBar.colorChosen("C=" + swItem.cname)
                    }
                    MTooltip { visible: swHover.containsMouse; text: swItem.cname }
                }
            }
        }

        MButton { visible: LibraryController.searchActive; text: "重置"; compact: true; pill: true; variant: "ghost"; onClicked: hueBar.clearRequested() }
        MIconButton { iconName: "close"; iconSize: 12; tooltipText: "收起"; buttonSize: 22; circular: true; onClicked: AppShellController.hueExplorerOpen = false }
    }
}
