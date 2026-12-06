// InlineColorPicker.qml — 上下文菜单内置实时 HSV 拾色器（2D SV 色板 + 彩虹色相条 + Hex 输入）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: pickerRoot

    property string hexColor: "#3B82F6"
    property bool writable: true

    signal dragStarted()
    signal colorPreviewed(string hex)
    signal dragFinished()
    signal colorCommitted(string hex)

    property real hue: 0.60
    property real sat: 0.76
    property real val: 0.96
    property bool syncingHexText: false

    readonly property color pureHueColor: Qt.hsva(pickerRoot.hue, 1.0, 1.0, 1.0)
    readonly property color pickedColor: Qt.hsva(pickerRoot.hue, pickerRoot.sat, pickerRoot.val, 1.0)
    readonly property string pickedHex: pickerRoot.rgbToHex(pickerRoot.pickedColor)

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

        let h = pickerRoot.hue
        if (d > 1e-6) {
            if (maxC === r) h = ((g - b) / d + (g < b ? 6.0 : 0.0)) / 6.0
            else if (maxC === g) h = ((b - r) / d + 2.0) / 6.0
            else h = ((r - g) / d + 4.0) / 6.0
        }
        const s = maxC > 1e-6 ? (d / maxC) : 0.0
        const v = maxC

        pickerRoot.hue = Math.max(0.0, Math.min(1.0, h))
        pickerRoot.sat = Math.max(0.0, Math.min(1.0, s))
        pickerRoot.val = Math.max(0.0, Math.min(1.0, v))
        return true
    }

    function syncFromExternal(hexStr: string): void {
        const seed = (hexStr && hexStr.trim().length > 0) ? hexStr.trim() : "#3B82F6"
        if (!pickerRoot.parseHexToHsv(seed)) {
            pickerRoot.parseHexToHsv("#3B82F6")
        }
        pickerRoot.syncHexInputFromHsv()
    }

    function syncHexInputFromHsv(): void {
        pickerRoot.syncingHexText = true
        hexInput.text = pickerRoot.pickedHex
        pickerRoot.syncingHexText = false
    }

    Component.onCompleted: syncFromExternal(pickerRoot.hexColor)

    implicitWidth: 256
    implicitHeight: pickerCol.implicitHeight + 12

    Rectangle {
        anchors.fill: parent
        radius: Theme.radiusSm
        color: Theme.isDark ? "#40000000" : "#120F0F18"
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            id: pickerCol
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: 6
            spacing: 7

            // 1. 2D 饱和度 / 明度色板
            Item {
                id: svPad
                Layout.fillWidth: true
                Layout.preferredHeight: 92

                Rectangle {
                    anchors.fill: parent
                    radius: Theme.radiusXs
                    color: pickerRoot.pureHueColor
                    clip: true

                    Rectangle {
                        anchors.fill: parent
                        radius: Theme.radiusXs
                        gradient: Gradient {
                            orientation: Gradient.Horizontal
                            GradientStop { position: 0.0; color: "#FFFFFFFF" }
                            GradientStop { position: 1.0; color: "#00FFFFFF" }
                        }
                    }

                    Rectangle {
                        anchors.fill: parent
                        radius: Theme.radiusXs
                        gradient: Gradient {
                            orientation: Gradient.Vertical
                            GradientStop { position: 0.0; color: "#00000000" }
                            GradientStop { position: 1.0; color: "#FF000000" }
                        }
                    }

                    Rectangle {
                        anchors.fill: parent
                        radius: Theme.radiusXs
                        color: "transparent"
                        border.width: 1
                        border.color: Theme.borderHud
                    }
                }

                Rectangle {
                    x: Math.round(pickerRoot.sat * svPad.width) - width * 0.5
                    y: Math.round((1.0 - pickerRoot.val) * svPad.height) - height * 0.5
                    width: 13
                    height: 13
                    radius: 7
                    color: pickerRoot.pickedColor
                    border.width: 2
                    border.color: "#FFFFFF"

                    Rectangle {
                        anchors.fill: parent
                        anchors.margins: -1
                        radius: 8
                        color: "transparent"
                        border.width: 1
                        border.color: "#66000000"
                    }
                }

                MouseArea {
                    anchors.fill: parent
                    enabled: pickerRoot.writable
                    cursorShape: Qt.CrossCursor

                    function updateSv(mx: real, my: real): void {
                        pickerRoot.sat = Math.max(0.0, Math.min(1.0, mx / Math.max(1, svPad.width)))
                        pickerRoot.val = Math.max(0.0, Math.min(1.0, 1.0 - my / Math.max(1, svPad.height)))
                        pickerRoot.syncHexInputFromHsv()
                        pickerRoot.colorPreviewed(pickerRoot.pickedHex)
                    }

                    onPressed: (mouse) => {
                        pickerRoot.dragStarted()
                        updateSv(mouse.x, mouse.y)
                    }
                    onPositionChanged: (mouse) => { if (pressed) updateSv(mouse.x, mouse.y) }
                    onReleased: pickerRoot.dragFinished()
                    onCanceled: pickerRoot.dragFinished()
                }
            }

            // 2. 色相彩虹滑条
            Item {
                id: hueBar
                Layout.fillWidth: true
                Layout.preferredHeight: 14

                Rectangle {
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.left: parent.left
                    anchors.right: parent.right
                    height: 9
                    radius: 5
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
                    x: Math.max(0, Math.min(hueBar.width - width, Math.round(pickerRoot.hue * (hueBar.width - width))))
                    anchors.verticalCenter: parent.verticalCenter
                    width: 14
                    height: 14
                    radius: 7
                    color: pickerRoot.pureHueColor
                    border.width: 2
                    border.color: "#FFFFFF"

                    Rectangle {
                        anchors.fill: parent
                        anchors.margins: -1
                        radius: 8
                        color: "transparent"
                        border.width: 1
                        border.color: "#55000000"
                    }
                }

                MouseArea {
                    anchors.fill: parent
                    enabled: pickerRoot.writable
                    cursorShape: Qt.PointingHandCursor

                    function updateHue(mx: real): void {
                        pickerRoot.hue = Math.max(0.0, Math.min(1.0, mx / Math.max(1, hueBar.width)))
                        pickerRoot.syncHexInputFromHsv()
                        pickerRoot.colorPreviewed(pickerRoot.pickedHex)
                    }

                    onPressed: (mouse) => {
                        pickerRoot.dragStarted()
                        updateHue(mouse.x)
                    }
                    onPositionChanged: (mouse) => { if (pressed) updateHue(mouse.x) }
                    onReleased: pickerRoot.dragFinished()
                    onCanceled: pickerRoot.dragFinished()
                }
            }

            // 3. 当前色块 + Hex 色值实时输入
            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                Rectangle {
                    Layout.preferredWidth: 22
                    Layout.preferredHeight: 22
                    radius: Theme.radiusXs
                    color: pickerRoot.pickedColor
                    border.width: 1
                    border.color: Theme.borderHud
                }

                MText {
                    text: "HEX"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightRegular
                }

                Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 24
                    radius: Theme.radiusXs
                    color: Theme.bgInput
                    border.width: 1
                    border.color: hexInput.activeFocus ? Theme.accent : Theme.borderSubtle

                    TextInput {
                        id: hexInput
                        anchors.fill: parent
                        anchors.leftMargin: 7
                        anchors.rightMargin: 7
                        verticalAlignment: TextInput.AlignVCenter
                        color: Theme.textPrimary
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        selectByMouse: true
                        readOnly: !pickerRoot.writable
                        maximumLength: 7
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.fontSizeXs
                        font.variableAxes: Theme.fontAxesRegular
                        clip: true

                        onTextEdited: {
                            if (!pickerRoot.syncingHexText && pickerRoot.parseHexToHsv(hexInput.text)) {
                                pickerRoot.colorCommitted(pickerRoot.pickedHex)
                            }
                        }
                        onAccepted: {
                            if (pickerRoot.parseHexToHsv(hexInput.text)) {
                                pickerRoot.syncHexInputFromHsv()
                                pickerRoot.colorCommitted(pickerRoot.pickedHex)
                            }
                        }
                    }
                }
            }
        }
    }
}
