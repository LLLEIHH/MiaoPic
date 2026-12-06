// BoardTextWeightPopover.qml — 字重向上弹出磨砂玻璃菜单（9 档预设字重 + 100~900 连续滑块）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: popRoot

    property bool open: false
    property Item backdropSource: null
    property int glassEpoch: 0
    property int currentWeight: 400
    property bool writable: true

    signal presetChosen(int weight)
    signal dragStarted()
    signal weightPreviewed(int weight)
    signal dragFinished()

    readonly property var weightPresets: [
        { weight: 100, name: "极细", sub: "100" },
        { weight: 200, name: "纤细", sub: "200" },
        { weight: 300, name: "细体", sub: "300" },
        { weight: 400, name: "常规", sub: "400" },
        { weight: 500, name: "中等", sub: "500" },
        { weight: 600, name: "半粗", sub: "600" },
        { weight: 700, name: "粗体", sub: "700" },
        { weight: 800, name: "特粗", sub: "800" },
        { weight: 900, name: "黑体", sub: "900" }
    ]

    implicitWidth: 214
    implicitHeight: card.implicitHeight + 10
    width: implicitWidth
    height: implicitHeight
    visible: popRoot.open || card.opacity > 0.01

    Item {
        id: card
        anchors.horizontalCenter: parent.horizontalCenter
        y: popRoot.open ? 0 : 8
        opacity: popRoot.open ? 1 : 0
        enabled: popRoot.open
        implicitWidth: 214
        implicitHeight: col.implicitHeight + 16
        width: implicitWidth
        height: implicitHeight

        Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
        Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }

        GlassSurface {
            anchors.fill: parent
            backdropSource: popRoot.backdropSource
            captureEpoch: popRoot.glassEpoch
            tintColor: Theme.glassHud
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusSearch
            enableShadow: true
            enableHighlight: true
        }

        // 拦截菜单背景点击，避免透传到画布清除选中态
        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.AllButtons
        }

        ColumnLayout {
            id: col
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: 8
            spacing: 2

            Repeater {
                model: popRoot.weightPresets

                delegate: Rectangle {
                    id: optRow
                    required property var modelData
                    readonly property int optWeight: Number(optRow.modelData.weight)
                    readonly property bool isActive: popRoot.currentWeight === optRow.optWeight

                    Layout.fillWidth: true
                    implicitHeight: 26
                    radius: Theme.radiusXs
                    color: optRow.isActive
                        ? Theme.accentSoft
                        : ((optMouse.containsMouse && popRoot.writable) ? Theme.bgHover : "transparent")

                    Behavior on color { ColorAnimation { duration: Theme.animFast } }

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 8
                        anchors.rightMargin: 8
                        spacing: 6

                        Item {
                            implicitWidth: 14
                            implicitHeight: 14

                            MIcon {
                                anchors.centerIn: parent
                                visible: optRow.isActive
                                name: "check"
                                size: 13
                                color: Theme.accentText
                            }
                        }

                        MText {
                            Layout.fillWidth: true
                            text: String(optRow.modelData.name)
                            color: optRow.isActive ? Theme.accentText : Theme.textPrimary
                            fontSize: Theme.fontSizeXs
                            fontWeight: optRow.optWeight
                        }

                        MText {
                            text: String(optRow.modelData.sub)
                            color: optRow.isActive ? Theme.accentText : Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightRegular
                        }
                    }

                    MouseArea {
                        id: optMouse
                        anchors.fill: parent
                        enabled: popRoot.writable
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: popRoot.presetChosen(optRow.optWeight)
                    }
                }
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.topMargin: 4
                Layout.bottomMargin: 4
                implicitHeight: 1
                color: Theme.borderDivider
            }

            GlassSliderRow {
                id: weightSlider
                objectName: "weightPopoverSlider"
                Layout.fillWidth: true
                label: "滑动字重"
                valueText: popRoot.currentWeight + ""
                minValue: 100
                maxValue: 900
                stepSize: 10
                value: popRoot.currentWeight
                writable: popRoot.writable
                onDragStarted: popRoot.dragStarted()
                onValuePreviewed: (v) => popRoot.weightPreviewed(Math.round(v))
                onDragFinished: popRoot.dragFinished()
            }
        }
    }
}
