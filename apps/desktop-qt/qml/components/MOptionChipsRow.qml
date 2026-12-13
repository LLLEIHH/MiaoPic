// MOptionChipsRow.qml — 通用可选项胶囊/按钮选择器行（支持单选、多选、色点预览与数值前后缀）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

RowLayout {
    id: chipsRoot

    property var model: []
    property var currentValue: null
    property var selectedValues: []
    property bool multiSelect: false
    property bool chipStyle: false
    property bool itemsEnabled: true
    property int chipHeight: 26
    property string labelPrefix: ""
    property string labelSuffix: ""
    property string buttonVariant: "default"

    signal selected(var value)

    function extractValue(entry: var): var {
        if (typeof entry === "object" && entry !== null) {
            if (entry.id !== undefined) return entry.id
            if (entry.value !== undefined) return entry.value
            if (entry.px !== undefined) return entry.px
            if (entry.mb !== undefined) return entry.mb
        }
        return entry
    }

    function extractLabel(entry: var): string {
        if (typeof entry === "object" && entry !== null && entry.label !== undefined) {
            return String(entry.label)
        }
        return chipsRoot.labelPrefix + String(entry) + chipsRoot.labelSuffix
    }

    function isValueActive(val: var): bool {
        if (chipsRoot.multiSelect) {
            return chipsRoot.selectedValues && chipsRoot.selectedValues.indexOf(val) >= 0
        }
        return chipsRoot.currentValue === val
    }

    spacing: 6

    Repeater {
        model: chipsRoot.chipStyle ? [] : chipsRoot.model
        delegate: MButton {
            id: optBtn
            required property var modelData
            readonly property var optVal: chipsRoot.extractValue(optBtn.modelData)
            readonly property bool isDanger: typeof optBtn.modelData === "object" && optBtn.modelData !== null && optBtn.modelData.danger === true
            readonly property bool isAct: chipsRoot.isValueActive(optBtn.optVal)

            text: chipsRoot.extractLabel(optBtn.modelData)
            compact: true
            enabled: chipsRoot.itemsEnabled && !(typeof optBtn.modelData === "object" && optBtn.modelData !== null && optBtn.modelData.enabled === false)
            active: optBtn.isAct
            variant: (optBtn.isDanger && optBtn.isAct) ? "danger" : chipsRoot.buttonVariant
            onClicked: chipsRoot.selected(optBtn.optVal)
        }
    }

    Repeater {
        model: chipsRoot.chipStyle ? chipsRoot.model : []
        delegate: Rectangle {
            id: optChip
            required property var modelData
            readonly property var optVal: chipsRoot.extractValue(optChip.modelData)
            readonly property string swatch: (typeof optChip.modelData === "object" && optChip.modelData !== null && optChip.modelData.swatch)
                ? String(optChip.modelData.swatch) : ""
            readonly property bool isAct: chipsRoot.isValueActive(optChip.optVal)

            implicitWidth: chipInner.implicitWidth + 14
            implicitHeight: chipsRoot.chipHeight
            radius: optChip.swatch.length > 0 ? Theme.radiusSm : Theme.radiusXs
            color: optChip.isAct ? Theme.accentSoft : (chipMouse.pressed ? Theme.bgPressed : (chipMouse.containsMouse ? Theme.bgHover : Theme.bgChip))
            border.width: 1
            border.color: optChip.isAct ? Theme.accentRing : (chipMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle)
            scale: (chipMouse.pressed && chipsRoot.itemsEnabled) ? 0.97 : 1.0

            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
            Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
            Behavior on scale { NumberAnimation { duration: 95; easing.type: Easing.OutCubic } }

            RowLayout {
                id: chipInner
                anchors.centerIn: parent
                spacing: 5

                Rectangle {
                    visible: optChip.swatch.length > 0
                    implicitWidth: 8
                    implicitHeight: 8
                    radius: 4
                    color: optChip.swatch.length > 0 ? optChip.swatch : "transparent"
                }

                MText {
                    text: chipsRoot.extractLabel(optChip.modelData)
                    color: optChip.isAct ? Theme.accentText : (chipMouse.containsMouse ? Theme.textPrimary : Theme.textBody)
                    fontSize: Theme.fontSizeXs
                    fontWeight: optChip.isAct ? Theme.weightEmphasis : Theme.weightRegular
                }
            }

            MouseArea {
                id: chipMouse
                anchors.fill: parent
                enabled: chipsRoot.itemsEnabled
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: chipsRoot.selected(optChip.optVal)
            }
        }
    }
}
