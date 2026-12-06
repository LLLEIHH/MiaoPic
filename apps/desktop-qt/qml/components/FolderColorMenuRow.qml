// FolderColorMenuRow.qml — 文件夹右键菜单内置颜色快捷切换行（恢复默认 + 8 组色相预设 + 自定义取色器入口）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: colorRowRoot

    property string currentColor: ""
    property bool writable: true

    signal colorSelected(string hex)
    signal customColorRequested()

    readonly property string normalizedCurrent: colorRowRoot.currentColor.trim().toUpperCase()
    readonly property var huePresets: [
        { name: "珊瑚红", hex: "#E55B5B" },
        { name: "琥珀橙", hex: "#E88B38" },
        { name: "暖金黄", hex: "#DCA82B" },
        { name: "翡翠绿", hex: "#34A86C" },
        { name: "青碧蓝", hex: "#26A6A6" },
        { name: "晴空蓝", hex: "#3B82F6" },
        { name: "靛罗紫", hex: "#7C5CE6" },
        { name: "樱花粉", hex: "#D9569B" }
    ]

    readonly property bool isCustomActive: {
        if (colorRowRoot.normalizedCurrent.length === 0) return false
        for (let i = 0; i < colorRowRoot.huePresets.length; ++i) {
            if (colorRowRoot.huePresets[i].hex === colorRowRoot.normalizedCurrent) return false
        }
        return true
    }

    implicitWidth: Math.max(216, contentCol.implicitWidth + 22)
    implicitHeight: visible ? 58 : 0
    height: visible ? implicitHeight : 0

    ColumnLayout {
        id: contentCol
        anchors.fill: parent
        anchors.leftMargin: 11
        anchors.rightMargin: 11
        anchors.topMargin: 5
        anchors.bottomMargin: 6
        spacing: 6

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            MText {
                text: "图标颜色"
                color: colorRowRoot.writable ? Theme.textSecondary : Theme.textMuted
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
            }

            Item { Layout.fillWidth: true }

            // 右侧快捷「自定义...」按钮（若当前使用非预设自定义色，同步展示色点）
            Rectangle {
                id: customLinkBtn
                implicitWidth: customBtnRow.implicitWidth + 10
                implicitHeight: 20
                radius: Theme.radiusXs
                color: (customBtnMouse.containsMouse && colorRowRoot.writable) ? Theme.bgHover : "transparent"

                RowLayout {
                    id: customBtnRow
                    anchors.centerIn: parent
                    spacing: 4

                    Rectangle {
                        visible: colorRowRoot.isCustomActive
                        Layout.preferredWidth: 9
                        Layout.preferredHeight: 9
                        radius: 5
                        color: colorRowRoot.isCustomActive ? colorRowRoot.normalizedCurrent : "transparent"
                        border.width: 1
                        border.color: Theme.borderSubtle
                    }

                    MText {
                        text: "自定义..."
                        color: colorRowRoot.writable
                            ? (customBtnMouse.containsMouse ? Theme.accentText : Theme.textSecondary)
                            : Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                    }
                }

                MouseArea {
                    id: customBtnMouse
                    anchors.fill: parent
                    enabled: colorRowRoot.writable
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: colorRowRoot.customColorRequested()
                }
            }
        }

        // 1 个默认复位圆点 + 8 个不同色相预设圆点（1 键瞬切）
        RowLayout {
            id: swatchRow
            Layout.fillWidth: true
            spacing: 5

            // 复位默认色圆点
            Item {
                id: resetSlot
                Layout.preferredWidth: 19
                Layout.preferredHeight: 19
                readonly property bool selected: colorRowRoot.normalizedCurrent.length === 0

                Rectangle {
                    anchors.centerIn: parent
                    width: resetSlot.selected ? 19 : (resetMouse.containsMouse ? 18 : 16)
                    height: width
                    radius: width * 0.5
                    color: Theme.isDark ? "#2A2B31" : "#E4E6EC"
                    border.width: resetSlot.selected ? 2 : 1
                    border.color: resetSlot.selected ? Theme.textPrimary : Theme.borderHud
                    opacity: colorRowRoot.writable ? 1.0 : 0.45

                    Behavior on width { NumberAnimation { duration: 120; easing.type: Easing.OutCubic } }

                    // 对角斜杠标识“恢复默认无色”
                    Rectangle {
                        anchors.centerIn: parent
                        width: 11
                        height: 1.5
                        radius: 1
                        rotation: -45
                        color: Theme.textSecondary
                    }
                }

                MouseArea {
                    id: resetMouse
                    anchors.fill: parent
                    enabled: colorRowRoot.writable
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: colorRowRoot.colorSelected("")
                }

                MTooltip {
                    visible: resetMouse.containsMouse
                    text: "默认颜色"
                }
            }

            Repeater {
                model: colorRowRoot.huePresets

                delegate: Item {
                    id: swatchSlot
                    required property int index
                    required property var modelData

                    readonly property string hex: String(swatchSlot.modelData.hex)
                    readonly property string label: String(swatchSlot.modelData.name)
                    readonly property bool selected: colorRowRoot.normalizedCurrent === swatchSlot.hex

                    Layout.preferredWidth: 19
                    Layout.preferredHeight: 19

                    Rectangle {
                        anchors.centerIn: parent
                        width: swatchSlot.selected ? 19 : (swatchMouse.containsMouse ? 18 : 16)
                        height: width
                        radius: width * 0.5
                        color: swatchSlot.hex
                        border.width: swatchSlot.selected ? 2 : 1
                        border.color: swatchSlot.selected
                            ? (Theme.isDark ? "#FFFFFF" : "#18181B")
                            : (Theme.isDark ? "#33FFFFFF" : "#22000000")
                        opacity: colorRowRoot.writable ? 1.0 : 0.45

                        Behavior on width { NumberAnimation { duration: 120; easing.type: Easing.OutCubic } }

                        Rectangle {
                            visible: swatchSlot.selected
                            anchors.centerIn: parent
                            width: 5
                            height: 5
                            radius: 3
                            color: "#FFFFFF"
                        }
                    }

                    MouseArea {
                        id: swatchMouse
                        anchors.fill: parent
                        enabled: colorRowRoot.writable
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: colorRowRoot.colorSelected(swatchSlot.hex)
                    }

                    MTooltip {
                        visible: swatchMouse.containsMouse
                        text: swatchSlot.label
                    }
                }
            }
        }
    }
}
