// GlassSliderRow.qml — Monolith Glass 紧凑数值滑块行（支持实时拖拽预览、步进微调与自定义数值展示）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: rowRoot

    property string label: ""
    property string valueText: ""
    property real minValue: 0
    property real maxValue: 100
    property real stepSize: 1
    property real value: 0
    property bool showSteppers: false
    property bool writable: true

    signal dragStarted()
    signal valuePreviewed(real nextValue)
    signal dragFinished()
    signal valueStepped(real nextValue)

    readonly property real clampedValue: Math.max(rowRoot.minValue, Math.min(rowRoot.maxValue, rowRoot.value))
    readonly property real ratio: (rowRoot.maxValue > rowRoot.minValue)
        ? ((rowRoot.clampedValue - rowRoot.minValue) / (rowRoot.maxValue - rowRoot.minValue))
        : 0.0

    function snapValue(raw: real): real {
        const clamped = Math.max(rowRoot.minValue, Math.min(rowRoot.maxValue, raw))
        if (rowRoot.stepSize > 0) {
            const steps = Math.round((clamped - rowRoot.minValue) / rowRoot.stepSize)
            return Math.max(rowRoot.minValue, Math.min(rowRoot.maxValue, rowRoot.minValue + steps * rowRoot.stepSize))
        }
        return clamped
    }

    implicitWidth: 256
    implicitHeight: 42

    ColumnLayout {
        anchors.fill: parent
        spacing: 4

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            MText {
                text: rowRoot.label
                color: rowRoot.writable ? Theme.textSecondary : Theme.textMuted
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
            }

            Item { Layout.fillWidth: true }

            MText {
                id: valueLabel
                objectName: "sliderValueLabel"
                Layout.alignment: Qt.AlignVCenter
                horizontalAlignment: Text.AlignRight
                text: rowRoot.valueText !== "" ? rowRoot.valueText : (Math.round(rowRoot.clampedValue) + "")
                color: rowRoot.writable ? Theme.textEmphasis : Theme.textMuted
                fontFamily: Theme.fontMono
                tabularNums: true
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightEmphasis
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            // 可选减号步进按钮
            Rectangle {
                visible: rowRoot.showSteppers
                Layout.preferredWidth: 22
                Layout.preferredHeight: 22
                radius: Theme.radiusXs
                color: (minusMouse.pressed && rowRoot.writable) ? Theme.bgPressed : ((minusMouse.containsMouse && rowRoot.writable) ? Theme.bgHover : Theme.bgChip)
                border.width: 1
                border.color: (minusMouse.containsMouse && rowRoot.writable) ? Theme.borderStrong : Theme.borderSubtle
                opacity: rowRoot.writable ? 1.0 : Theme.disabledOpacity
                Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

                MIcon {
                    anchors.centerIn: parent
                    name: "minus"
                    size: 12
                    color: Theme.textPrimary
                }

                MouseArea {
                    id: minusMouse
                    anchors.fill: parent
                    anchors.margins: -2
                    enabled: rowRoot.writable
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        const next = rowRoot.snapValue(rowRoot.clampedValue - Math.max(1, rowRoot.stepSize))
                        rowRoot.valueStepped(next)
                    }
                }
            }

            // 轨道 + 游标滑块
            Item {
                id: trackBox
                Layout.fillWidth: true
                Layout.preferredHeight: 22

                Rectangle {
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.left: parent.left
                    anchors.right: parent.right
                    height: 4
                    radius: Math.round(height * 0.5)
                    color: Theme.sliderTrack

                    Rectangle {
                        anchors.left: parent.left
                        anchors.top: parent.top
                        anchors.bottom: parent.bottom
                        width: Math.max(0, Math.min(parent.width, parent.width * rowRoot.ratio))
                        radius: Math.round(height * 0.5)
                        color: rowRoot.writable ? Theme.accent : Theme.textMuted
                    }
                }

                Rectangle {
                    id: thumb
                    x: Math.max(0, Math.min(trackBox.width - width, Math.round(rowRoot.ratio * (trackBox.width - width))))
                    anchors.verticalCenter: parent.verticalCenter
                    width: trackMouse.pressed ? 14 : (trackMouse.containsMouse ? 13 : 12)
                    height: width
                    radius: width * 0.5
                    color: Theme.sliderThumb
                    border.width: 2
                    border.color: rowRoot.writable ? Theme.accent : Theme.textMuted

                    Behavior on width { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }

                    // 拖拽态柔和聚焦环
                    Rectangle {
                        anchors { fill: parent; margins: -3 }
                        z: -1
                        radius: width * 0.5
                        color: Theme.accentSoft
                        opacity: (trackMouse.pressed && rowRoot.writable) ? 1.0 : 0.0
                        Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
                    }
                }

                MouseArea {
                    id: trackMouse
                    anchors.fill: parent
                    enabled: rowRoot.writable
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor

                    function emitAt(mx: real): void {
                        const usable = Math.max(1, trackBox.width - 12)
                        const t = Math.max(0.0, Math.min(1.0, (mx - 6) / usable))
                        const raw = rowRoot.minValue + t * (rowRoot.maxValue - rowRoot.minValue)
                        rowRoot.valuePreviewed(rowRoot.snapValue(raw))
                    }

                    onPressed: (mouse) => {
                        rowRoot.dragStarted()
                        emitAt(mouse.x)
                    }
                    onPositionChanged: (mouse) => {
                        if (pressed) emitAt(mouse.x)
                    }
                    onReleased: rowRoot.dragFinished()
                    onCanceled: rowRoot.dragFinished()
                }
            }

            // 可选加号步进按钮
            Rectangle {
                visible: rowRoot.showSteppers
                Layout.preferredWidth: 22
                Layout.preferredHeight: 22
                radius: Theme.radiusXs
                color: (plusMouse.pressed && rowRoot.writable) ? Theme.bgPressed : ((plusMouse.containsMouse && rowRoot.writable) ? Theme.bgHover : Theme.bgChip)
                border.width: 1
                border.color: (plusMouse.containsMouse && rowRoot.writable) ? Theme.borderStrong : Theme.borderSubtle
                opacity: rowRoot.writable ? 1.0 : Theme.disabledOpacity
                Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

                MIcon {
                    anchors.centerIn: parent
                    name: "plus"
                    size: 12
                    color: Theme.textPrimary
                }

                MouseArea {
                    id: plusMouse
                    anchors.fill: parent
                    anchors.margins: -2
                    enabled: rowRoot.writable
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        const next = rowRoot.snapValue(rowRoot.clampedValue + Math.max(1, rowRoot.stepSize))
                        rowRoot.valueStepped(next)
                    }
                }
            }
        }
    }
}
