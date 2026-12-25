// MIconButton.qml — Atelier 极简图标按钮（克制留白、顺滑按压回弹、无多余框线噪声）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

Button {
    id: control

    property string iconName: ""
    property string iconText: ""
    property string tooltipText: ""
    property bool active: false
    property bool danger: false
    property bool circular: false
    property int buttonSize: Theme.controlHeight
    property int iconSize: Math.max(12, Math.round(buttonSize * 0.54 / 2) * 2)

    readonly property string resolvedSvgName: {
        if (control.iconName.length > 0) return control.iconName
        switch (control.iconText) {
        case "+": return "plus"
        case "−":
        case "-": return "minus"
        case "✕":
        case "×": return "close"
        case "✎": return "edit"
        case "↗": return "external"
        case "↓": return "download"
        case "‹": return "chevron-left"
        case "›": return "chevron-right"
        case "⛶": return "maximize"
        case "⧉": return "copy"
        case "🔒": return "lock"
        case "⇄": return "flip-h"
        case "↻": return "rotate-cw"
        case "↺": return "rotate-ccw"
        case "▶": return "play"
        case "⏸": return "pause"
        case "▤": return "filmstrip"
        case "ℹ": return "info"
        case "✦": return "smart"
        case "◉": return "circle-dot"
        case "◎": return "circle"
        default: return ""
        }
    }
    readonly property color resolvedColor: {
        if (control.danger && (control.hovered || control.down)) return Theme.textOnDanger
        if (control.active) return Theme.accentText
        return control.hovered ? Theme.textPrimary : Theme.textSecondary
    }

    implicitWidth: control.buttonSize
    implicitHeight: control.buttonSize
    padding: 0
    hoverEnabled: true
    focusPolicy: Qt.TabFocus
    scale: (control.down && control.enabled) ? 0.93 : 1.0
    Behavior on scale { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }

    Accessible.role: Accessible.Button
    Accessible.name: control.tooltipText.length > 0 ? control.tooltipText : (control.resolvedSvgName.length > 0 ? control.resolvedSvgName : control.iconText)
    Accessible.checked: control.active

    HoverHandler {
        cursorShape: control.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
    }

    contentItem: Item {
        opacity: control.enabled ? 1.0 : Theme.disabledOpacity
        Behavior on opacity { NumberAnimation { duration: Theme.animMicro } }

        MIcon {
            anchors.centerIn: parent
            visible: control.resolvedSvgName.length > 0
            name: control.resolvedSvgName
            size: control.iconSize
            color: control.resolvedColor
            forceMonochrome: control.danger && (control.hovered || control.down)
        }

        MText {
            anchors.centerIn: parent
            visible: control.resolvedSvgName.length === 0
            text: control.iconText
            fontSize: Math.max(Theme.fontSizeXs, Math.round(control.buttonSize * 0.54 / 2) * 2)
            fontWeight: control.active ? Theme.weightEmphasis : Theme.weightRegular
            color: control.resolvedColor
            horizontalAlignment: Qt.AlignHCenter
            verticalAlignment: Qt.AlignVCenter
        }
    }

    background: Rectangle {
        radius: control.circular ? Math.round(height * 0.5) : Theme.radiusSm
        antialiasing: true
        opacity: control.enabled ? 1.0 : Theme.disabledOpacity
        color: {
            if (control.danger && (control.hovered || control.down)) return Theme.closeHover
            if (control.active) return control.down ? Theme.accentRing : (control.hovered ? Theme.accentRing : Theme.accentSoft)
            return control.down ? Theme.bgPressed : (control.hovered ? Theme.bgHover : "transparent")
        }
        Behavior on color { ColorAnimation { duration: Theme.animMicro } }

        Rectangle {
            anchors { fill: parent; margins: -2 }
            z: -1
            radius: parent.radius + 2
            color: "transparent"
            border.width: Theme.focusRingWidth
            border.color: Theme.focusRingColor
            opacity: control.visualFocus ? 0.85 : 0.0
            Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
        }
    }

    MTooltip {
        visible: control.hovered && control.tooltipText.length > 0
        text: control.tooltipText
    }
}
