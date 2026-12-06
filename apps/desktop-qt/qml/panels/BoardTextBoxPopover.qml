// BoardTextBoxPopover.qml — 文字底框向上弹出磨砂玻璃编辑面板（颜色 / 透明度 / 圆角大小）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: popRoot

    property bool open: false
    property Item backdropSource: null
    property int glassEpoch: 0
    property string bgColor: ""
    property int bgOpacityPercent: 100
    property int bgRadius: 8
    property bool writable: true
    property bool customPickerExpanded: false

    readonly property var bgColorPresets: [
        { name: "深炭", hex: "#18181E" },
        { name: "石墨灰", hex: "#2A2A32" },
        { name: "柔白", hex: "#F5F5F7" },
        { name: "暖米黄", hex: "#FEF3C7" },
        { name: "绯红底", hex: "#4C1D24" },
        { name: "深琥珀", hex: "#452A12" },
        { name: "森绿底", hex: "#143D2E" },
        { name: "深钴蓝", hex: "#1E3A5F" }
    ]

    onOpenChanged: if (!open) customPickerExpanded = false

    implicitWidth: 274
    implicitHeight: card.implicitHeight + 10
    width: implicitWidth
    height: implicitHeight
    visible: popRoot.open || card.opacity > 0.01

    Item {
        id: card
        anchors.horizontalCenter: parent.horizontalCenter
        y: popRoot.open ? 0 : 8
        opacity: popRoot.open ? 1 : 0
        enabled: popRoot.open
        implicitWidth: 274
        implicitHeight: col.implicitHeight + 20
        width: implicitWidth
        height: implicitHeight

        Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
        Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }

        GlassSurface {
            anchors.fill: parent
            backdropSource: popRoot.backdropSource
            captureEpoch: popRoot.glassEpoch + (popRoot.customPickerExpanded ? 100 : 0)
            tintColor: Theme.glassHud
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusSearch
            enableShadow: true
            enableHighlight: true
        }

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
        }

        ColumnLayout {
            id: col
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: 10
            spacing: 9

            MText {
                text: "文字底框"
                color: Theme.textPrimary
                fontSize: Theme.fontSizeSm
                fontWeight: Theme.weightEmphasis
            }

            GlassColorSwatchRow {
                Layout.fillWidth: true
                label: "底框颜色"
                currentColor: popRoot.bgColor
                defaultSeedHex: Theme.isDark ? "#2A2A32" : "#F5F5F7"
                swatches: popRoot.bgColorPresets
                pickerExpanded: popRoot.customPickerExpanded
                writable: popRoot.writable
                onCustomToggleRequested: popRoot.customPickerExpanded = !popRoot.customPickerExpanded
                onColorSelected: (hex) => BoardController.setSelectedTextBgColor(hex, false)
                onDragStarted: BoardController.beginSelectedTextStyleEdit()
                onColorPreviewed: (hex) => BoardController.setSelectedTextBgColor(hex, true)
                onDragFinished: BoardController.commitStyleEdit()
                onColorCommitted: (hex) => BoardController.setSelectedTextBgColor(hex, false)
            }

            GlassSliderRow {
                objectName: "bgOpacitySlider"
                Layout.fillWidth: true
                label: "透明度"
                valueText: popRoot.bgOpacityPercent + "%"
                minValue: 0
                maxValue: 100
                stepSize: 1
                value: popRoot.bgOpacityPercent
                writable: popRoot.writable
                onDragStarted: BoardController.beginSelectedTextStyleEdit()
                onValuePreviewed: (v) => BoardController.setSelectedTextBgOpacity(Math.round(v), true)
                onDragFinished: BoardController.commitStyleEdit()
            }

            GlassSliderRow {
                objectName: "bgRadiusSlider"
                Layout.fillWidth: true
                label: "圆角大小"
                valueText: popRoot.bgRadius + " px"
                minValue: 0
                maxValue: 48
                stepSize: 1
                value: popRoot.bgRadius
                writable: popRoot.writable
                onDragStarted: BoardController.beginSelectedTextStyleEdit()
                onValuePreviewed: (v) => BoardController.setSelectedTextBgRadius(Math.round(v), true)
                onDragFinished: BoardController.commitStyleEdit()
            }
        }
    }
}
