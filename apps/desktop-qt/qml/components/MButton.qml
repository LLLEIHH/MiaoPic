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
    implicitWidth: Math.max(Math.ceil(contentText.implicitWidth) + (control.compact ? 16 : 22), 32)
    topPadding: 0
    bottomPadding: 0
    leftPadding: control.compact ? 8 : 11
    rightPadding: control.compact ? 8 : 11
    hoverEnabled: true
    focusPolicy: Qt.NoFocus
    scale: (control.down && control.enabled) ? 0.975 : 1.0
    Behavior on scale { NumberAnimation { duration: 95; easing.type: Easing.OutCubic } }

    HoverHandler {
        cursorShape: control.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
    }

    contentItem: MText {
        id: contentText
        text: control.text
        fontSize: control.compact ? Theme.fontSizeXs : Theme.fontSizeMd
        fontWeight: (control.variant === "primary" || control.active) ? Theme.weightEmphasis : Theme.weightRegular
        color: {
            if (control.variant === "primary") return Theme.textOnAccent
            if (control.variant === "danger") return Theme.statusError
            if (control.active) return Theme.accentText
            return control.hovered ? Theme.textPrimary : Theme.textBody
        }
        horizontalAlignment: Qt.AlignHCenter
        verticalAlignment: Qt.AlignVCenter
        elideRight: true
    }

    background: Rectangle {
        radius: Theme.radiusSm
        opacity: control.enabled ? 1.0 : 0.42
        color: {
            if (control.variant === "primary") {
                return control.down ? Theme.accentPressed : (control.hovered ? Theme.accentHover : Theme.accent)
            }
            if (control.variant === "danger") {
                return control.down ? Theme.dangerHover : (control.hovered ? Theme.dangerHover : Theme.dangerSoft)
            }
            if (control.variant === "ghost") {
                if (control.active) return Theme.accentSoft
                return control.down ? Theme.bgPressed : (control.hovered ? Theme.bgHover : "transparent")
            }
            if (control.active) return Theme.accentSoft
            return control.down ? Theme.bgPressed : (control.hovered ? Theme.bgHover : Theme.bgChip)
        }
        border.width: control.variant === "ghost" && !control.active ? 0 : 1
        border.color: {
            if (control.variant === "primary") return control.down ? Theme.accentPressed : (control.hovered ? Theme.accentHover : Theme.accent)
            if (control.variant === "danger") return control.hovered ? Theme.statusError : Theme.dangerRing
            if (control.active) return Theme.accentRing
            return control.hovered ? Theme.borderStrong : Theme.borderSubtle
        }

        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

        // 主操作按钮顶部微光折边（macOS / Linear 质感）
        Rectangle {
            visible: control.variant === "primary" && control.enabled
            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 1 }
            height: 1
            radius: Theme.radiusSm
            color: Theme.isDark ? "#2EFFFFFF" : "#38FFFFFF"
        }
    }
}
