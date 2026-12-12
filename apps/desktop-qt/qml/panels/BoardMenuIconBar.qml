// BoardMenuIconBar.qml — 白板右键菜单行内紧凑图标栏（6方向对齐 / 2方向分布 / 4方向层级）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: barRoot

    property string label: ""
    property string shortcutHint: ""
    property var buttons: [] // [{ op, icon, tip, enabled? }]
    property bool barEnabled: true
    property int menuInnerWidth: 248

    signal actionTriggered(string op)

    implicitWidth: menuInnerWidth
    implicitHeight: visible ? 32 : 0
    width: menuInnerWidth
    height: visible ? implicitHeight : 0

    RowLayout {
        anchors {
            fill: parent
            leftMargin: 11
            rightMargin: 8
        }
        spacing: 4

        MText {
            text: barRoot.label
            color: barRoot.barEnabled ? Theme.textBody : Theme.textMuted
            fontSize: Theme.fontSizeMd
            fontWeight: Theme.weightRegular
        }

        MText {
            visible: barRoot.shortcutHint.length > 0
            text: barRoot.shortcutHint
            color: Theme.textMuted
            fontSize: Theme.fontSizeXs
        }

        Item { Layout.fillWidth: true }

        RowLayout {
            spacing: 2

            Repeater {
                model: barRoot.buttons
                delegate: Rectangle {
                    id: btnWrap
                    required property var modelData
                    readonly property bool itemEnabled: barRoot.barEnabled
                        && (btnWrap.modelData.enabled === undefined ? true : Boolean(btnWrap.modelData.enabled))

                    implicitWidth: 24
                    implicitHeight: 24
                    radius: Theme.radiusXs
                    color: (btnMouse.containsMouse && btnWrap.itemEnabled) ? Theme.bgHover : "transparent"

                    MIcon {
                        anchors.centerIn: parent
                        name: String(btnWrap.modelData.icon || "")
                        size: 14
                        color: btnWrap.itemEnabled
                            ? (btnMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary)
                            : Theme.textMuted
                    }

                    MouseArea {
                        id: btnMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        enabled: btnWrap.itemEnabled
                        cursorShape: btnWrap.itemEnabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                        onClicked: barRoot.actionTriggered(String(btnWrap.modelData.op || ""))
                    }

                    MTooltip {
                        visible: btnMouse.containsMouse && String(btnWrap.modelData.tip || "").length > 0
                        text: String(btnWrap.modelData.tip || "")
                    }
                }
            }
        }
    }
}
