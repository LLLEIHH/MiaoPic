// MToggleSwitch.qml — Monolith Glass 标准药丸拨动开关（单向绑定 checked + toggled 信号，防卡片内点击穿透）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: switchRoot

    property bool checked: false
    property bool compact: false
    property string label: ""
    // "right" | "left"
    property string labelPosition: "right"

    signal toggled(bool nextChecked)

    readonly property int trackWidth: switchRoot.compact ? 32 : 36
    readonly property int trackHeight: switchRoot.compact ? 18 : 20
    readonly property int knobSize: switchRoot.compact ? 12 : 14
    readonly property int knobInset: 3

    implicitWidth: row.implicitWidth
    implicitHeight: Math.max(switchRoot.trackHeight, row.implicitHeight)
    opacity: switchRoot.enabled ? 1.0 : 0.42

    RowLayout {
        id: row
        anchors.verticalCenter: parent.verticalCenter
        spacing: 7

        MText {
            visible: switchRoot.label.length > 0 && switchRoot.labelPosition === "left"
            Layout.alignment: Qt.AlignVCenter
            text: switchRoot.label
            color: switchRoot.checked ? Theme.textPrimary : Theme.textSecondary
            fontSize: switchRoot.compact ? Theme.fontSizeXs : Theme.fontSizeSm
            fontWeight: Theme.weightRegular
        }

        Rectangle {
            id: track
            Layout.alignment: Qt.AlignVCenter
            Layout.preferredWidth: switchRoot.trackWidth
            Layout.preferredHeight: switchRoot.trackHeight
            implicitWidth: switchRoot.trackWidth
            implicitHeight: switchRoot.trackHeight
            radius: Math.round(height * 0.5)
            antialiasing: true
            color: {
                if (switchRoot.checked) {
                    return switchMouse.containsMouse && switchRoot.enabled ? Theme.accentHover : Theme.accent
                }
                if (Theme.isDark) {
                    return switchMouse.containsMouse && switchRoot.enabled ? "#45FFFFFF" : "#33FFFFFF"
                }
                return switchMouse.containsMouse && switchRoot.enabled ? "#380F1118" : "#290F1118"
            }

            Behavior on color { ColorAnimation { duration: Theme.animFast } }

            Rectangle {
                id: knob
                width: switchRoot.knobSize
                height: switchRoot.knobSize
                radius: switchRoot.knobSize * 0.5
                y: switchRoot.knobInset
                x: switchRoot.checked
                    ? (track.width - width - switchRoot.knobInset)
                    : switchRoot.knobInset
                color: switchRoot.checked ? Theme.textOnAccent : "#FFFFFF"
                antialiasing: true

                Behavior on x { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
            }
        }

        MText {
            visible: switchRoot.label.length > 0 && switchRoot.labelPosition !== "left"
            Layout.alignment: Qt.AlignVCenter
            text: switchRoot.label
            color: switchRoot.checked ? Theme.textPrimary : Theme.textSecondary
            fontSize: switchRoot.compact ? Theme.fontSizeXs : Theme.fontSizeSm
            fontWeight: Theme.weightRegular
        }
    }

    MouseArea {
        id: switchMouse
        anchors.fill: parent
        enabled: switchRoot.enabled
        hoverEnabled: true
        cursorShape: switchRoot.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
        onClicked: (mouse) => {
            mouse.accepted = true
            switchRoot.toggled(!switchRoot.checked)
        }
    }
}
