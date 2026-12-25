// MButton.qml — Atelier 建筑级交互按钮（微弹按压反馈 + 主操作顶光折边 + 清晰状态层级）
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
    property bool pill: false

    implicitHeight: control.compact ? Theme.controlHeightSm : Theme.controlHeight
    implicitWidth: Math.max(Math.ceil(contentText.implicitWidth) + (control.compact ? 22 : 30), 34)
    topPadding: 0
    bottomPadding: 0
    leftPadding: control.compact ? 11 : 15
    rightPadding: control.compact ? 11 : 15
    hoverEnabled: true
    focusPolicy: Qt.TabFocus
    opacity: control.enabled ? 1.0 : Theme.disabledOpacity
    scale: (control.down && control.enabled) ? 0.97 : 1.0
    Behavior on opacity { NumberAnimation { duration: Theme.animMicro } }
    Behavior on scale { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }

    Accessible.role: Accessible.Button
    Accessible.name: control.text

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
        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
        horizontalAlignment: Qt.AlignHCenter
        verticalAlignment: Qt.AlignVCenter
        elideRight: true
    }

    background: Rectangle {
        radius: control.pill ? Math.round(height * 0.5) : Theme.radiusSm
        antialiasing: true
        color: {
            if (control.variant === "primary") {
                return control.down ? Theme.accentPressed : (control.hovered ? Theme.accentHover : Theme.accent)
            }
            if (control.variant === "danger") {
                return control.down ? Theme.dangerPressed : (control.hovered ? Theme.dangerHover : Theme.dangerSoft)
            }
            if (control.variant === "ghost") {
                if (control.active) return Theme.accentSoft
                return control.down ? Theme.bgPressed : (control.hovered ? Theme.bgHover : "transparent")
            }
            if (control.active) return Theme.accentSoft
            return control.down ? Theme.bgPressed : (control.hovered ? Theme.bgHover : Theme.bgChip)
        }
        border.width: (control.variant === "danger" && control.hovered) ? 1 : (control.variant === "default" && !control.active ? 1 : 0)
        border.color: control.variant === "danger" ? Theme.dangerRing : Theme.borderSubtle

        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

        // 键盘焦点外环（仅 Tab 导航可见，不影响鼠标点击观感）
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

        // 主操作按钮顶部微光折射边
        Rectangle {
            visible: control.variant === "primary" && control.enabled
            anchors { left: parent.left; right: parent.right; top: parent.top; leftMargin: control.pill ? 10 : 4; rightMargin: control.pill ? 10 : 4; topMargin: 1 }
            height: 1
            radius: 0.5
            color: Theme.highlightPrimaryTop
        }
    }
}
