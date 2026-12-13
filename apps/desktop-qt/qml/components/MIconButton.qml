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
    property int buttonSize: Theme.controlHeight
    property int iconSize: Math.max(12, Math.round(buttonSize * 0.56))

    readonly property string resolvedSvgName: {
        if (control.iconName.length > 0) return control.iconName
        if (control.iconText === "+") return "plus"
        if (control.iconText === "−" || control.iconText === "-") return "minus"
        if (control.iconText === "✕" || control.iconText === "×") return "close"
        if (control.iconText === "✎") return "edit"
        if (control.iconText === "↗") return "external"
        return ""
    }
    readonly property color resolvedColor: {
        if (control.danger && control.hovered) return Theme.textOnAccent
        if (control.active) return Theme.accentText
        return control.hovered ? Theme.textPrimary : Theme.textSecondary
    }

    implicitWidth: control.buttonSize
    implicitHeight: control.buttonSize
    padding: 0
    hoverEnabled: true
    focusPolicy: Qt.NoFocus
    scale: (control.down && control.enabled) ? 0.93 : 1.0
    Behavior on scale { NumberAnimation { duration: 95; easing.type: Easing.OutCubic } }

    HoverHandler {
        cursorShape: control.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
    }

    contentItem: Item {
        opacity: control.enabled ? 1.0 : 0.35

        MIcon {
            anchors.centerIn: parent
            visible: control.resolvedSvgName.length > 0
            name: control.resolvedSvgName
            size: control.iconSize
            color: control.resolvedColor
        }

        MText {
            anchors.centerIn: parent
            visible: control.resolvedSvgName.length === 0
            text: control.iconText
            fontSize: Math.max(12, Math.round(control.buttonSize * 0.54 / 2) * 2)
            fontWeight: control.active ? Theme.weightEmphasis : Theme.weightRegular
            color: control.resolvedColor
            horizontalAlignment: Qt.AlignHCenter
            verticalAlignment: Qt.AlignVCenter
        }
    }

    background: Rectangle {
        radius: Theme.radiusSm
        opacity: control.enabled ? 1.0 : 0.4
        color: {
            if (control.danger && control.hovered) return Theme.closeHover
            if (control.active) return control.down ? Theme.accentRing : Theme.accentSoft
            return control.down ? Theme.bgPressed : (control.hovered ? Theme.bgHover : "transparent")
        }
        border.width: control.active ? 1 : 0
        border.color: Theme.accentRing

        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
    }

    MTooltip {
        visible: control.hovered && control.tooltipText.length > 0
        text: control.tooltipText
    }
}
