pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: root

    ColumnLayout {
        anchors.fill: parent
        spacing: Theme.spacingMd

        // 交互控制面板
        Rectangle {
            Layout.fillWidth: true
            radius: Theme.radiusMd
            color: Theme.bgSurface
            border.width: 1
            border.color: Theme.borderSubtle
            implicitHeight: controlLayout.implicitHeight + Theme.spacingMd * 2

            ColumnLayout {
                id: controlLayout
                anchors.fill: parent
                anchors.margins: Theme.spacingMd
                spacing: Theme.spacingMd

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.spacingSm

                    TextField {
                        id: echoInput
                        Layout.fillWidth: true
                        text: "hello-miaopic-v2"
                        placeholderText: "输入心跳回显消息..."
                        color: Theme.textPrimary
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        placeholderTextColor: Theme.textMuted
                        font.pixelSize: Theme.fontSizeMd
                        leftPadding: 12
                        rightPadding: 12
                        topPadding: 8
                        bottomPadding: 8

                        background: Rectangle {
                            radius: Theme.radiusSm
                            color: Theme.bgElevated
                            border.width: 1
                            border.color: echoInput.activeFocus ? Theme.borderStrong : Theme.borderSubtle
                        }
                    }

                    SpinBox {
                        id: waitSpin
                        from: 0
                        to: 12000
                        stepSize: 100
                        value: 150
                        editable: true
                        implicitWidth: 132

                        contentItem: TextInput {
                            text: String(waitSpin.value)
                            color: Theme.textPrimary
                            selectionColor: Theme.textSelectionBg
                            selectedTextColor: Theme.textSelectionFg
                            selectByMouse: true
                            font.pixelSize: Theme.fontSizeMd
                            horizontalAlignment: Qt.AlignHCenter
                            verticalAlignment: Qt.AlignVCenter
                            readOnly: !waitSpin.editable
                            validator: waitSpin.validator
                            inputMethodHints: Qt.ImhDigitsOnly
                        }

                        background: Rectangle {
                            radius: Theme.radiusSm
                            color: Theme.bgElevated
                            border.width: 1
                            border.color: Theme.borderSubtle
                        }
                    }

                    Text {
                        text: "ms"
                        color: Theme.textSecondary
                        font.pixelSize: Theme.fontSizeSm
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.spacingSm

                    Button {
                        id: pingButton
                        text: EngineController.busy ? "心跳执行中..." : "发送异步心跳 (ping_engine)"
                        enabled: EngineController.ready
                        onClicked: EngineController.ping(echoInput.text, waitSpin.value)

                        contentItem: Text {
                            text: pingButton.text
                            color: Theme.textOnAccent
                            font.pixelSize: Theme.fontSizeMd
                            font.variableAxes: Theme.fontAxesEmphasis
                            horizontalAlignment: Text.AlignHCenter
                            verticalAlignment: Text.AlignVCenter
                        }

                        background: Rectangle {
                            radius: Theme.radiusSm
                            implicitHeight: 36
                            implicitWidth: 210
                            color: pingButton.down
                                   ? Theme.textSecondary
                                   : (pingButton.hovered ? Theme.textPrimary : Theme.accent)
                            opacity: pingButton.enabled ? 1.0 : 0.45
                        }
                    }

                    Button {
                        id: errButton
                        text: "触发超限错误 (>10s)"
                        enabled: EngineController.ready
                        onClicked: EngineController.ping("error-probe", 10001)

                        contentItem: Text {
                            text: errButton.text
                            color: Theme.textBody
                            font.pixelSize: Theme.fontSizeXs
                            horizontalAlignment: Text.AlignHCenter
                            verticalAlignment: Text.AlignVCenter
                        }

                        background: Rectangle {
                            radius: Theme.radiusSm
                            implicitHeight: 36
                            implicitWidth: 156
                            color: errButton.hovered ? Theme.bgHover : Theme.bgElevated
                            border.width: 1
                            border.color: Theme.borderSubtle
                            opacity: errButton.enabled ? 1.0 : 0.45
                        }
                    }

                    Item { Layout.fillWidth: true }

                    Rectangle {
                        implicitWidth: 22
                        implicitHeight: 22
                        radius: 4
                        color: "transparent"
                        border.width: 2
                        border.color: EngineController.busy ? Theme.statusBusy : Theme.borderStrong

                        RotationAnimation on rotation {
                            from: 0
                            to: 360
                            duration: 1400
                            loops: Animation.Infinite
                            running: root.visible
                        }
                    }

                    Text {
                        text: "GUI 活跃指示"
                        color: Theme.textMuted
                        font.pixelSize: Theme.fontSizeXs
                    }
                }
            }
        }

        // 返回结果展示卡片
        Rectangle {
            Layout.fillWidth: true
            Layout.fillHeight: true
            radius: Theme.radiusMd
            color: Theme.bgSurface
            border.width: 1
            border.color: Theme.borderSubtle

            ColumnLayout {
                anchors.fill: parent
                anchors.margins: Theme.spacingMd
                spacing: Theme.spacingSm

                RowLayout {
                    Layout.fillWidth: true

                    Text {
                        text: "Rust 异步响应"
                        color: Theme.textEmphasis
                        font.pixelSize: Theme.fontSizeMd
                        font.variableAxes: Theme.fontAxesEmphasis
                    }

                    Item { Layout.fillWidth: true }

                    Text {
                        text: "累计成功次数：" + EngineController.pingCount
                        color: Theme.textSecondary
                        font.pixelSize: Theme.fontSizeXs
                    }
                }

                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: 1
                    color: Theme.borderSubtle
                }

                GridLayout {
                    Layout.fillWidth: true
                    columns: 2
                    columnSpacing: Theme.spacingLg
                    rowSpacing: Theme.spacingSm

                    Text { text: "状态"; color: Theme.textSecondary; font.pixelSize: Theme.fontSizeXs }
                    Text {
                        text: EngineController.lastStatus
                        color: EngineController.lastErrorCode.length > 0
                               ? Theme.statusError
                               : Theme.textBody
                        font.pixelSize: Theme.fontSizeXs
                        font.variableAxes: Theme.fontAxesRegular
                    }

                    Text { text: "引擎 / 版本"; color: Theme.textSecondary; font.pixelSize: Theme.fontSizeSm }
                    Text {
                        text: EngineController.lastEngine.length > 0
                              ? (EngineController.lastEngine + " v" + EngineController.lastVersion)
                              : "—"
                        color: Theme.textPrimary
                        font.pixelSize: Theme.fontSizeSm
                    }

                    Text { text: "运行线程"; color: Theme.textSecondary; font.pixelSize: Theme.fontSizeSm }
                    Text {
                        text: EngineController.lastRuntime.length > 0
                              ? (EngineController.lastRuntime + " (PID " + EngineController.lastPid + ")")
                              : "—"
                        color: Theme.textPrimary
                        font.pixelSize: Theme.fontSizeSm
                    }

                    Text { text: "实测等待"; color: Theme.textSecondary; font.pixelSize: Theme.fontSizeSm }
                    Text {
                        text: EngineController.pingCount > 0
                              ? (EngineController.lastWaitedMs.toFixed(2) + " ms")
                              : "—"
                        color: Theme.textPrimary
                        font.pixelSize: Theme.fontSizeSm
                    }

                    Text { text: "回显内容"; color: Theme.textSecondary; font.pixelSize: Theme.fontSizeSm }
                    Text {
                        text: EngineController.lastEcho.length > 0 ? EngineController.lastEcho : "—"
                        color: Theme.textPrimary
                        font.pixelSize: Theme.fontSizeSm
                    }

                    Text {
                        visible: EngineController.lastErrorCode.length > 0
                        text: "错误码"
                        color: Theme.statusError
                        font.pixelSize: Theme.fontSizeSm
                    }
                    Text {
                        visible: EngineController.lastErrorCode.length > 0
                        text: EngineController.lastErrorCode + " · " + EngineController.lastErrorMessage
                        color: Theme.statusError
                        font.pixelSize: Theme.fontSizeSm
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }
                }

                Item { Layout.fillHeight: true }
            }
        }
    }
}
