// MToggleSwitch.qml — Atelier 有机弹性药丸开关（按压微拉伸 + 顺滑回弹滑块）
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

    readonly property int trackWidth: switchRoot.compact ? 32 : 38
    readonly property int trackHeight: switchRoot.compact ? 18 : 22
    readonly property int knobSize: switchRoot.compact ? 12 : 16
    readonly property int knobInset: 3

    implicitWidth: row.implicitWidth
    implicitHeight: Math.max(switchRoot.trackHeight, row.implicitHeight)
    opacity: switchRoot.enabled ? 1.0 : 0.42

    RowLayout {
        id: row
        anchors.verticalCenter: parent.verticalCenter
        spacing: 8

        MText {
            visible: switchRoot.label.length > 0 && switchRoot.labelPosition === "left"
            Layout.alignment: Qt.AlignVCenter
            text: switchRoot.label
            color: switchRoot.checked ? Theme.textPrimary : Theme.textSecondary
            fontSize: switchRoot.compact ? Theme.fontSizeXs : Theme.fontSizeSm
            fontWeight: Theme.weightRegular
            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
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
                    return switchMouse.containsMouse && switchRoot.enabled ? "#38FFFFFF" : "#26FFFFFF"
                }
                return switchMouse.containsMouse && switchRoot.enabled ? "#30121218" : "#22121218"
            }

            Behavior on color { ColorAnimation { duration: Theme.animFast } }

            Rectangle {
                id: knob
                readonly property real stretchedW: (switchMouse.pressed && switchRoot.enabled)
                    ? (switchRoot.knobSize + 3) : switchRoot.knobSize
                width: stretchedW
                height: switchRoot.knobSize
                radius: switchRoot.knobSize * 0.5
                y: switchRoot.knobInset
                x: switchRoot.checked
                    ? (track.width - width - switchRoot.knobInset)
                    : switchRoot.knobInset
                color: switchRoot.checked ? Theme.textOnAccent : "#FFFFFF"
                antialiasing: true

                Behavior on width { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }
                Behavior on x { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutBack; easing.overshoot: 0.7 } }
            }
        }

        MText {
            visible: switchRoot.label.length > 0 && switchRoot.labelPosition !== "left"
            Layout.alignment: Qt.AlignVCenter
            text: switchRoot.label
            color: switchRoot.checked ? Theme.textPrimary : Theme.textSecondary
            fontSize: switchRoot.compact ? Theme.fontSizeXs : Theme.fontSizeSm
            fontWeight: Theme.weightRegular
            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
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
