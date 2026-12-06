// GlassColorSwatchRow.qml — 玻璃上下文菜单专用配色行（恢复默认 + 8 色预设 + 可展开内联 HSV 拾色器）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: swatchRoot

    property string label: "颜色"
    property string currentColor: ""
    property string defaultSeedHex: "#3B82F6"
    property var swatches: []
    property bool pickerExpanded: false
    property bool writable: true

    signal colorSelected(string hex)
    signal customToggleRequested()
    signal dragStarted()
    signal colorPreviewed(string hex)
    signal dragFinished()
    signal colorCommitted(string hex)

    readonly property string normalizedCurrent: swatchRoot.currentColor.trim().toUpperCase()
    readonly property bool isCustomActive: {
        if (swatchRoot.normalizedCurrent.length === 0) return false
        const list = swatchRoot.swatches || []
        for (let i = 0; i < list.length; ++i) {
            if (String(list[i].hex).toUpperCase() === swatchRoot.normalizedCurrent) return false
        }
        return true
    }

    onPickerExpandedChanged: {
        if (swatchRoot.pickerExpanded) {
            const seed = swatchRoot.normalizedCurrent.length > 0
                ? swatchRoot.normalizedCurrent
                : swatchRoot.defaultSeedHex
            inlinePicker.syncFromExternal(seed)
        }
    }

    implicitWidth: 256
    implicitHeight: rootCol.implicitHeight

    ColumnLayout {
        id: rootCol
        anchors.left: parent.left
        anchors.right: parent.right
        spacing: 6

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            MText {
                text: swatchRoot.label
                color: swatchRoot.writable ? Theme.textSecondary : Theme.textMuted
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
            }

            Item { Layout.fillWidth: true }

            Rectangle {
                implicitWidth: customRow.implicitWidth + 10
                implicitHeight: 20
                radius: Theme.radiusXs
                color: swatchRoot.pickerExpanded
                    ? Theme.accentSoft
                    : ((customMouse.containsMouse && swatchRoot.writable) ? Theme.bgHover : "transparent")
                border.width: swatchRoot.pickerExpanded ? 1 : 0
                border.color: Theme.accentRing

                RowLayout {
                    id: customRow
                    anchors.centerIn: parent
                    spacing: 4

                    Rectangle {
                        visible: swatchRoot.isCustomActive
                        Layout.preferredWidth: 9
                        Layout.preferredHeight: 9
                        radius: 5
                        color: swatchRoot.isCustomActive ? swatchRoot.normalizedCurrent : "transparent"
                        border.width: 1
                        border.color: Theme.borderHud
                    }

                    MText {
                        text: swatchRoot.pickerExpanded ? "收起色板" : "自定义..."
                        color: !swatchRoot.writable
                            ? Theme.textMuted
                            : (swatchRoot.pickerExpanded || customMouse.containsMouse ? Theme.accentText : Theme.textSecondary)
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                    }
                }

                MouseArea {
                    id: customMouse
                    anchors.fill: parent
                    enabled: swatchRoot.writable
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: swatchRoot.customToggleRequested()
                }
            }
        }

        // 1 个恢复默认圆点 + 预设色点行
        RowLayout {
            Layout.fillWidth: true
            spacing: 0

            // 恢复主题默认色圆点
            Item {
                id: resetSlot
                Layout.fillWidth: true
                Layout.preferredHeight: 22
                readonly property bool selected: swatchRoot.normalizedCurrent.length === 0

                Rectangle {
                    anchors.centerIn: parent
                    width: resetSlot.selected ? 20 : (resetMouse.containsMouse ? 19 : 17)
                    height: width
                    radius: width * 0.5
                    color: Theme.isDark ? "#2A2B31" : "#E4E6EC"
                    border.width: resetSlot.selected ? 2 : 1
                    border.color: resetSlot.selected ? Theme.textPrimary : Theme.borderHud
                    opacity: swatchRoot.writable ? 1.0 : 0.45

                    Behavior on width { NumberAnimation { duration: 110; easing.type: Easing.OutCubic } }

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
                    enabled: swatchRoot.writable
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: swatchRoot.colorSelected("")
                }

                MTooltip {
                    visible: resetMouse.containsMouse
                    text: "跟随主题默认"
                }
            }

            Repeater {
                model: swatchRoot.swatches

                delegate: Item {
                    id: dotSlot
                    required property int index
                    required property var modelData

                    readonly property string hex: String(dotSlot.modelData.hex).toUpperCase()
                    readonly property string label: String(dotSlot.modelData.name)
                    readonly property bool selected: swatchRoot.normalizedCurrent === dotSlot.hex

                    Layout.fillWidth: true
                    Layout.preferredHeight: 22

                    Rectangle {
                        anchors.centerIn: parent
                        width: dotSlot.selected ? 20 : (dotMouse.containsMouse ? 19 : 17)
                        height: width
                        radius: width * 0.5
                        color: dotSlot.hex
                        border.width: dotSlot.selected ? 2 : 1
                        border.color: dotSlot.selected
                            ? Theme.accent
                            : (Theme.isDark ? "#38FFFFFF" : "#26000000")
                        opacity: swatchRoot.writable ? 1.0 : 0.45

                        Behavior on width { NumberAnimation { duration: 110; easing.type: Easing.OutCubic } }
                    }

                    MouseArea {
                        id: dotMouse
                        anchors.fill: parent
                        enabled: swatchRoot.writable
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            swatchRoot.colorSelected(dotSlot.hex)
                            if (swatchRoot.pickerExpanded) {
                                inlinePicker.syncFromExternal(dotSlot.hex)
                            }
                        }
                    }

                    MTooltip {
                        visible: dotMouse.containsMouse
                        text: dotSlot.label
                    }
                }
            }
        }

        // 内联展开的 HSV 拾色器
        InlineColorPicker {
            id: inlinePicker
            visible: swatchRoot.pickerExpanded
            Layout.fillWidth: true
            writable: swatchRoot.writable
            hexColor: swatchRoot.normalizedCurrent.length > 0
                ? swatchRoot.normalizedCurrent
                : swatchRoot.defaultSeedHex
            onDragStarted: swatchRoot.dragStarted()
            onColorPreviewed: (hex) => swatchRoot.colorPreviewed(hex)
            onDragFinished: swatchRoot.dragFinished()
            onColorCommitted: (hex) => swatchRoot.colorCommitted(hex)
        }
    }
}
