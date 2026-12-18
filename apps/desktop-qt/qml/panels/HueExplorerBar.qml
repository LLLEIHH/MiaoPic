// HueExplorerBar.qml — Monolith Glass 跨目录 CIELAB 色相探索悬浮条
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: hueBar

    property Item backdropSource: null
    property bool scrollThrottled: false

    signal colorChosen(string colorToken)
    signal clearRequested()

    implicitHeight: 38
    height: 38

    GlassSurface {
        anchors.fill: parent
        backdropSource: hueBar.backdropSource
        throttleActive: hueBar.scrollThrottled
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusSearch
        enableShadow: true
    }

    RowLayout {
        anchors { fill: parent; leftMargin: 12; rightMargin: 10 }
        spacing: 8

        MText { text: "色相探索"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }

        RowLayout {
            Layout.fillWidth: true
            spacing: 5

            Repeater {
                model: SearchController.colorPresets
                delegate: Rectangle {
                    id: swItem
                    required property var modelData
                    readonly property string cname: String(swItem.modelData.name || "")
                    readonly property string chex: String(swItem.modelData.hex || "")

                    Layout.fillWidth: true
                    Layout.maximumWidth: 66
                    implicitHeight: 24
                    radius: Theme.radiusXs
                    color: swHover.pressed ? Theme.bgPressed : (swHover.containsMouse ? Theme.bgHover : Theme.bgChip)
                    border.width: 1
                    border.color: swHover.containsMouse ? Theme.borderStrong : Theme.borderSubtle
                    scale: swHover.pressed ? 0.96 : 1.0

                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                    Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
                    Behavior on scale { NumberAnimation { duration: 90; easing.type: Easing.OutCubic } }

                    RowLayout {
                        anchors { horizontalCenter: parent.horizontalCenter; top: parent.top; bottom: parent.bottom }
                        spacing: 4
                        Rectangle {
                            Layout.alignment: Qt.AlignVCenter
                            implicitWidth: 10; implicitHeight: 10; radius: 5
                            color: swItem.chex.length > 0 ? swItem.chex : Theme.accent
                            border.width: 1; border.color: Theme.borderCard
                        }
                        MText { Layout.alignment: Qt.AlignVCenter; text: swItem.cname; color: swHover.containsMouse ? Theme.textPrimary : Theme.textBody; fontSize: Theme.fontSizeXs }
                    }

                    MouseArea {
                        id: swHover
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: hueBar.colorChosen("C=" + swItem.cname)
                    }
                }
            }
        }

        MButton { visible: LibraryController.searchActive; text: "重置"; compact: true; variant: "ghost"; onClicked: hueBar.clearRequested() }
        MIconButton { iconText: "✕"; tooltipText: "收起色相探索条"; buttonSize: 22; onClicked: AppShellController.hueExplorerOpen = false }
    }
}
