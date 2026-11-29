pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import MiaoPic

Button {
    id: control

    // default | primary | ghost | danger
    property string variant: "default"
    property bool compact: false
    property bool active: false

    implicitHeight: control.compact ? Theme.controlHeightSm : Theme.controlHeight
    implicitWidth: Math.max(contentText.implicitWidth + (control.compact ? 16 : 22), 32)
    hoverEnabled: true
    focusPolicy: Qt.NoFocus

    contentItem: MText {
        id: contentText
        text: control.text
        fontSize: control.compact ? Theme.fontSizeXs : Theme.fontSizeSm
        fontWeight: (control.variant === "primary" || control.active) ? Theme.weightDemibold : Theme.weightRegular
        color: {
            if (control.variant === "primary") return Theme.textOnAccent
            if (control.variant === "danger") return Theme.statusError
            if (control.active) return Theme.accentText
            return control.hovered ? Theme.textPrimary : Theme.textSecondary
        }
        horizontalAlignment: Qt.AlignHCenter
        verticalAlignment: Qt.AlignVCenter
        elideRight: true
    }

    background: Rectangle {
        radius: Theme.radiusSm
        opacity: control.enabled ? 1.0 : 0.45
        color: {
            if (control.variant === "primary") {
                return control.down ? Theme.accentHover : (control.hovered ? Theme.accentHover : Theme.accent)
            }
            if (control.variant === "ghost") {
                if (control.active) return Theme.accentSoft
                return control.down ? Theme.accentSoft : (control.hovered ? Theme.bgHover : "transparent")
            }
            if (control.active) return Theme.accentSoft
            return control.down ? Theme.bgHover : (control.hovered ? Theme.bgHover : Theme.bgChip)
        }
        border.width: control.variant === "ghost" && !control.active ? 0 : 1
        border.color: {
            if (control.variant === "primary") return Theme.accent
            if (control.variant === "danger") return Theme.statusError
            if (control.active) return Theme.accentRing
            return control.hovered ? Theme.borderStrong : Theme.borderSubtle
        }
    }
}
