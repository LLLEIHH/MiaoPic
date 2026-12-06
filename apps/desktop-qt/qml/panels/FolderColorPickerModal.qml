// FolderColorPickerModal.qml — 零延迟 Monolith Glass 主题一致自定义文件夹颜色选择器（HSV 色板 + 色相滑条 + Hex + 实时预览）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

MModal {
    id: pickerModal

    property string targetFolderId: ""
    property string targetFolderName: ""
    property real hue: 0.60
    property real sat: 0.76
    property real val: 0.96
    property bool syncingHexText: false

    readonly property color pureHueColor: Qt.hsva(pickerModal.hue, 1.0, 1.0, 1.0)
    readonly property color pickedColor: Qt.hsva(pickerModal.hue, pickerModal.sat, pickerModal.val, 1.0)
    readonly property string pickedHex: pickerModal.rgbToHex(pickerModal.pickedColor)

    readonly property var quickHues: [
        { name: "珊瑚红", hex: "#E55B5B" },
        { name: "赤橘橙", hex: "#E8703A" },
        { name: "琥珀橙", hex: "#E89B38" },
        { name: "暖金黄", hex: "#DCA82B" },
        { name: "嫩芽绿", hex: "#76B947" },
        { name: "翡翠绿", hex: "#34A86C" },
        { name: "青碧蓝", hex: "#26A6A6" },
        { name: "天青蓝", hex: "#2D9CDB" },
        { name: "晴空蓝", hex: "#3B82F6" },
        { name: "深钴蓝", hex: "#4F5BD5" },
        { name: "靛罗紫", hex: "#7C5CE6" },
        { name: "樱花粉", hex: "#D9569B" }
    ]

    function rgbToHex(c: color): string {
        const r = Math.max(0, Math.min(255, Math.round(c.r * 255))).toString(16).padStart(2, "0")
        const g = Math.max(0, Math.min(255, Math.round(c.g * 255))).toString(16).padStart(2, "0")
        const b = Math.max(0, Math.min(255, Math.round(c.b * 255))).toString(16).padStart(2, "0")
        return ("#" + r + g + b).toUpperCase()
    }

    function parseHexToHsv(hexStr: string): bool {
        let raw = hexStr.trim()
        if (raw.startsWith("#")) raw = raw.slice(1)
        if (raw.length === 3 && /^[0-9a-fA-F]{3}$/.test(raw)) {
            raw = raw[0] + raw[0] + raw[1] + raw[1] + raw[2] + raw[2]
        }
        if (raw.length !== 6 || !/^[0-9a-fA-F]{6}$/.test(raw)) return false

        const r = parseInt(raw.slice(0, 2), 16) / 255.0
        const g = parseInt(raw.slice(2, 4), 16) / 255.0
        const b = parseInt(raw.slice(4, 6), 16) / 255.0
        const maxC = Math.max(r, g, b)
        const minC = Math.min(r, g, b)
        const d = maxC - minC

        let h = pickerModal.hue
        if (d > 1e-6) {
            if (maxC === r) h = ((g - b) / d + (g < b ? 6.0 : 0.0)) / 6.0
            else if (maxC === g) h = ((b - r) / d + 2.0) / 6.0
            else h = ((r - g) / d + 4.0) / 6.0
        }
        const s = maxC > 1e-6 ? (d / maxC) : 0.0
        const v = maxC

        pickerModal.hue = Math.max(0.0, Math.min(1.0, h))
        pickerModal.sat = Math.max(0.0, Math.min(1.0, s))
        pickerModal.val = Math.max(0.0, Math.min(1.0, v))
        return true
    }

    function syncHexInputFromHsv(): void {
        pickerModal.syncingHexText = true
        hexInput.text = pickerModal.pickedHex
        pickerModal.syncingHexText = false
    }

    function openForFolder(folderId: string, folderName: string, currentColor: string): void {
        pickerModal.targetFolderId = folderId
        pickerModal.targetFolderName = folderName || ""
        const seed = (currentColor && currentColor.trim().length > 0) ? currentColor.trim() : "#3B82F6"
        if (!pickerModal.parseHexToHsv(seed)) {
            pickerModal.parseHexToHsv("#3B82F6")
        }
        pickerModal.syncHexInputFromHsv()
        pickerModal.open = true
    }

    function applyColor(): void {
        if (pickerModal.targetFolderId.length > 0) {
            OrganizeController.setFolderColor(pickerModal.targetFolderId, pickerModal.pickedHex)
        }
        pickerModal.open = false
        pickerModal.closed()
    }

    function resetDefaultColor(): void {
        if (pickerModal.targetFolderId.length > 0) {
            OrganizeController.setFolderColor(pickerModal.targetFolderId, "")
        }
        pickerModal.open = false
        pickerModal.closed()
    }

    title: pickerModal.targetFolderName.length > 0
        ? ("图标颜色 · " + pickerModal.targetFolderName)
        : "自定义文件夹图标颜色"
    dialogWidth: 368

    ColumnLayout {
        Layout.fillWidth: true
        spacing: 12

        // 1. GPU 零延迟 2D 饱和度 / 明度拾色板
        Item {
            id: svPad
            Layout.fillWidth: true
            Layout.preferredHeight: 158

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusSm
                color: pickerModal.pureHueColor
                clip: true

                // 左白 → 右透明（饱和度轴）
                Rectangle {
                    anchors.fill: parent
                    radius: Theme.radiusSm
                    gradient: Gradient {
                        orientation: Gradient.Horizontal
                        GradientStop { position: 0.0; color: "#FFFFFFFF" }
                        GradientStop { position: 1.0; color: "#00FFFFFF" }
                    }
                }

                // 上透明 → 下纯黑（明度轴）
                Rectangle {
                    anchors.fill: parent
                    radius: Theme.radiusSm
                    gradient: Gradient {
                        orientation: Gradient.Vertical
                        GradientStop { position: 0.0; color: "#00000000" }
                        GradientStop { position: 1.0; color: "#FF000000" }
                    }
                }

                // 细微边框
                Rectangle {
                    anchors.fill: parent
                    radius: Theme.radiusSm
                    color: "transparent"
                    border.width: 1
                    border.color: Theme.borderHud
                }
            }

            // 拾色游标圆环
            Rectangle {
                x: Math.round(pickerModal.sat * svPad.width) - width * 0.5
                y: Math.round((1.0 - pickerModal.val) * svPad.height) - height * 0.5
                width: 16
                height: 16
                radius: 8
                color: pickerModal.pickedColor
                border.width: 2
                border.color: "#FFFFFF"

                Rectangle {
                    anchors.fill: parent
                    anchors.margins: -1
                    radius: 9
                    color: "transparent"
                    border.width: 1
                    border.color: "#66000000"
                }
            }

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.CrossCursor
                function updateSv(mx: real, my: real): void {
                    pickerModal.sat = Math.max(0.0, Math.min(1.0, mx / Math.max(1, svPad.width)))
                    pickerModal.val = Math.max(0.0, Math.min(1.0, 1.0 - my / Math.max(1, svPad.height)))
                    pickerModal.syncHexInputFromHsv()
                }
                onPressed: (mouse) => updateSv(mouse.x, mouse.y)
                onPositionChanged: (mouse) => { if (pressed) updateSv(mouse.x, mouse.y) }
            }
        }

        // 2. 全色相彩虹滑条（0° ~ 360°）
        Item {
            id: hueBar
            Layout.fillWidth: true
            Layout.preferredHeight: 18

            Rectangle {
                anchors.verticalCenter: parent.verticalCenter
                anchors.left: parent.left
                anchors.right: parent.right
                height: 12
                radius: 6
                border.width: 1
                border.color: Theme.borderSubtle
                gradient: Gradient {
                    orientation: Gradient.Horizontal
                    GradientStop { position: 0.000; color: "#FF0000" }
                    GradientStop { position: 0.167; color: "#FFFF00" }
                    GradientStop { position: 0.333; color: "#00FF00" }
                    GradientStop { position: 0.500; color: "#00FFFF" }
                    GradientStop { position: 0.667; color: "#0000FF" }
                    GradientStop { position: 0.833; color: "#FF00FF" }
                    GradientStop { position: 1.000; color: "#FF0000" }
                }
            }

            Rectangle {
                x: Math.max(0, Math.min(hueBar.width - width, Math.round(pickerModal.hue * (hueBar.width - width))))
                anchors.verticalCenter: parent.verticalCenter
                width: 18
                height: 18
                radius: 9
                color: pickerModal.pureHueColor
                border.width: 2.5
                border.color: "#FFFFFF"

                Rectangle {
                    anchors.fill: parent
                    anchors.margins: -1
                    radius: 10
                    color: "transparent"
                    border.width: 1
                    border.color: "#55000000"
                }
            }

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                function updateHue(mx: real): void {
                    pickerModal.hue = Math.max(0.0, Math.min(1.0, mx / Math.max(1, hueBar.width)))
                    pickerModal.syncHexInputFromHsv()
                }
                onPressed: (mouse) => updateHue(mouse.x)
                onPositionChanged: (mouse) => { if (pressed) updateHue(mouse.x) }
            }
        }

        // 3. 实时预览（侧栏图标 + 色块）与 Hex 色值输入
        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            // 文件夹图标实时效果预览胶囊
            Rectangle {
                Layout.fillWidth: true
                Layout.preferredHeight: Theme.controlHeight
                radius: Theme.radiusSm
                color: Theme.bgCanvas
                border.width: 1
                border.color: Theme.borderSubtle

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 9
                    anchors.rightMargin: 9
                    spacing: 7

                    MIcon {
                        Layout.alignment: Qt.AlignVCenter
                        Layout.preferredWidth: 16
                        Layout.preferredHeight: 16
                        name: "folder-open"
                        size: 16
                        color: pickerModal.pickedColor
                    }

                    MText {
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignVCenter
                        text: pickerModal.targetFolderName.length > 0 ? pickerModal.targetFolderName : "文件夹预览"
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeSm
                        fontWeight: Theme.weightEmphasis
                        elideRight: true
                    }

                    Rectangle {
                        Layout.alignment: Qt.AlignVCenter
                        Layout.preferredWidth: 16
                        Layout.preferredHeight: 16
                        radius: 4
                        color: pickerModal.pickedColor
                        border.width: 1
                        border.color: Theme.borderHud
                    }
                }
            }

            // Hex 色值输入框（支持双向实时编辑）
            Rectangle {
                Layout.preferredWidth: 106
                Layout.preferredHeight: Theme.controlHeight
                radius: Theme.radiusSm
                color: Theme.bgElevated
                border.width: 1
                border.color: hexInput.activeFocus ? Theme.accent : Theme.borderSubtle

                TextInput {
                    id: hexInput
                    anchors.fill: parent
                    anchors.leftMargin: 8
                    anchors.rightMargin: 8
                    verticalAlignment: TextInput.AlignVCenter
                    horizontalAlignment: TextInput.AlignHCenter
                    color: Theme.textPrimary
                    selectionColor: Theme.textSelectionBg
                    selectedTextColor: Theme.textSelectionFg
                    selectByMouse: true
                    maximumLength: 7
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.fontSizeSm
                    font.variableAxes: Theme.fontAxesRegular
                    clip: true

                    onTextEdited: {
                        if (!pickerModal.syncingHexText) {
                            pickerModal.parseHexToHsv(hexInput.text)
                        }
                    }
                    onAccepted: pickerModal.applyColor()
                }
            }
        }

        // 4. 12 色相快选条（一键跳至对应色相后再微调）
        RowLayout {
            Layout.fillWidth: true
            spacing: 0

            Repeater {
                model: pickerModal.quickHues

                delegate: Item {
                    id: qDot
                    required property int index
                    required property var modelData
                    readonly property string hex: String(qDot.modelData.hex)
                    readonly property string label: String(qDot.modelData.name)
                    readonly property bool active: pickerModal.pickedHex === qDot.hex

                    Layout.fillWidth: true
                    Layout.preferredHeight: 22

                    Rectangle {
                        anchors.centerIn: parent
                        width: qDot.active ? 20 : (qMouse.containsMouse ? 19 : 17)
                        height: width
                        radius: width * 0.5
                        color: qDot.hex
                        border.width: qDot.active ? 2 : 1
                        border.color: qDot.active
                            ? (Theme.isDark ? "#FFFFFF" : "#18181B")
                            : (Theme.isDark ? "#33FFFFFF" : "#22000000")

                        Behavior on width { NumberAnimation { duration: 110; easing.type: Easing.OutCubic } }

                        Rectangle {
                            visible: qDot.active
                            anchors.centerIn: parent
                            width: 5
                            height: 5
                            radius: 3
                            color: "#FFFFFF"
                        }
                    }

                    MouseArea {
                        id: qMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            pickerModal.parseHexToHsv(qDot.hex)
                            pickerModal.syncHexInputFromHsv()
                        }
                    }

                    MTooltip {
                        visible: qMouse.containsMouse
                        text: qDot.label
                    }
                }
            }
        }

        // 5. 底部操作栏
        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: 2
            spacing: 8

            MButton {
                text: "恢复默认"
                compact: true
                variant: "ghost"
                onClicked: pickerModal.resetDefaultColor()
            }

            Item { Layout.fillWidth: true }

            MButton {
                text: "取消"
                compact: true
                variant: "ghost"
                onClicked: {
                    pickerModal.open = false
                    pickerModal.closed()
                }
            }

            MButton {
                text: "应用颜色"
                compact: true
                variant: "primary"
                onClicked: pickerModal.applyColor()
            }
        }
    }
}
