pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

MModal {
    id: modalRoot

    property var selectedAssetIds: []
    property string magickPathInput: ""
    property int magickConcInput: 2

    title: "Sidecar 进程隔离插件与 Tier 2 引擎"
    dialogWidth: 620

    onOpenChanged: {
        if (open) {
            PluginController.refreshPlugins()
            const st = PluginController.magickStatus
            magickPathInput = st && st.binPath ? String(st.binPath) : ""
            magickConcInput = st && st.maxConcurrency ? Number(st.maxConcurrency) : 2
        }
    }

    FileDialog {
        id: magickPicker
        title: "选择 ImageMagick (magick.exe)"
        nameFilters: ["ImageMagick (magick.exe magick)", "所有文件 (*)"]
        onAccepted: {
            const p = selectedFile.toString().replace(/^file:\/\/\//, "")
            modalRoot.magickPathInput = p
        }
    }

    ColumnLayout {
        Layout.fillWidth: true
        spacing: Theme.spacingMd

        // 顶部状态摘要
        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            MText {
                Layout.fillWidth: true
                text: "脱离 Node.js 的纯原生 Sidecar 沙箱 · Windows Job Object 隔离 · stdio JSON-RPC 2.0"
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
            }

            MButton {
                text: "刷新清单"
                compact: true
                onClicked: PluginController.refreshPlugins()
            }
        }

        // 插件列表
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 8

            Repeater {
                model: PluginController.plugins
                delegate: Rectangle {
                    id: pCard
                    required property var modelData
                    readonly property string pid: String(pCard.modelData.id || "")
                    readonly property bool pEnabled: pCard.modelData.enabled !== false
                    readonly property bool pResolved: pCard.modelData.entryResolved === true
                    readonly property var pPerms: pCard.modelData.permissions ? pCard.modelData.permissions : []
                    readonly property var pActions: pCard.modelData.actions ? pCard.modelData.actions : []

                    Layout.fillWidth: true
                    implicitHeight: cardCol.implicitHeight + 18
                    radius: Theme.radiusMd
                    color: Theme.bgCanvas
                    border.width: 1
                    border.color: pEnabled ? Theme.borderSubtle : Theme.borderDivider

                    ColumnLayout {
                        id: cardCol
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.margins: 10
                        spacing: 6

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8

                            MText {
                                text: String(pCard.modelData.name || pCard.pid)
                                color: Theme.textEmphasis
                                fontSize: Theme.fontSizeMd
                                fontWeight: Theme.weightEmphasis
                            }

                            MPill {
                                label: "v" + String(pCard.modelData.version || "1.0.0")
                            }

                            MPill {
                                label: pCard.pResolved ? (pCard.pEnabled ? "已就绪" : "已停用") : "缺少 Sidecar"
                                active: pCard.pResolved && pCard.pEnabled
                            }

                            Item { Layout.fillWidth: true }

                            MButton {
                                text: pCard.pEnabled ? "停用" : "启用"
                                compact: true
                                onClicked: PluginController.setPluginEnabled(pCard.pid, !pCard.pEnabled)
                            }

                            MButton {
                                text: "清理数据"
                                compact: true
                                enabled: !LibraryController.readOnly
                                onClicked: PluginController.cleanupPluginData(pCard.pid)
                            }
                        }

                        MText {
                            Layout.fillWidth: true
                            text: String(pCard.modelData.description || "")
                            color: Theme.textSecondary
                            fontSize: Theme.fontSizeXs
                            maxLines: 2
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6

                            MText {
                                text: "权限："
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                            }

                            Flow {
                                Layout.fillWidth: true
                                spacing: 4

                                Repeater {
                                    model: pCard.pPerms
                                    delegate: Rectangle {
                                        required property string modelData
                                        implicitWidth: permTxt.implicitWidth + 10
                                        implicitHeight: 20
                                        radius: 4
                                        color: Theme.bgElevated
                                        border.width: 1
                                        border.color: Theme.borderDivider

                                        MText {
                                            id: permTxt
                                            anchors.centerIn: parent
                                            text: parent.modelData
                                            color: Theme.textSecondary
                                            fontSize: Theme.fontSizeXs
                                        }
                                    }
                                }
                            }

                            Repeater {
                                model: pCard.pActions
                                delegate: MButton {
                                    id: runActBtn
                                    required property var modelData
                                    text: String(runActBtn.modelData.title)
                                    compact: true
                                    variant: "primary"
                                    enabled: pCard.pEnabled && pCard.pResolved && !PluginController.running
                                    onClicked: PluginController.runAction(
                                        pCard.pid,
                                        String(runActBtn.modelData.id),
                                        modalRoot.selectedAssetIds
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }

        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

        // ImageMagick Tier 2 管理面板
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 8

            RowLayout {
                Layout.fillWidth: true
                spacing: 8

                MText {
                    text: "ImageMagick Tier 2 管理面板"
                    color: Theme.textEmphasis
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightEmphasis
                }

                MPill {
                    readonly property bool avail: PluginController.magickStatus && PluginController.magickStatus.available === true
                    label: avail ? ("已就绪 · " + String(PluginController.magickStatus.source || "")) : "未检测到（Tier 1 正常）"
                    active: avail
                }

                Item { Layout.fillWidth: true }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: 30
                    radius: Theme.radiusSm
                    color: Theme.bgCanvas
                    border.width: 1
                    border.color: Theme.borderSubtle

                    TextInput {
                        anchors.fill: parent
                        anchors.leftMargin: 8
                        anchors.rightMargin: 8
                        verticalAlignment: TextInput.AlignVCenter
                        text: modalRoot.magickPathInput
                        onTextEdited: modalRoot.magickPathInput = text
                        selectByMouse: true
                        color: Theme.textBody
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.fontSizeXs
                        font.variableAxes: Theme.fontAxesRegular
                        clip: true

                        MText {
                            anchors.verticalCenter: parent.verticalCenter
                            visible: modalRoot.magickPathInput.length === 0
                            text: "留空自动发现，或指定 magick.exe 绝对路径..."
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }
                    }
                }

                MButton {
                    text: "浏览..."
                    compact: true
                    onClicked: magickPicker.open()
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                MText {
                    text: "最大并发 Sidecar："
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                }

                Repeater {
                    model: [1, 2, 3, 4]
                    delegate: MButton {
                        required property int modelData
                        text: String(modelData)
                        compact: true
                        active: modalRoot.magickConcInput === modelData
                        onClicked: modalRoot.magickConcInput = modelData
                    }
                }

                Item { Layout.fillWidth: true }

                MButton {
                    text: "应用并重新探测"
                    compact: true
                    variant: "primary"
                    enabled: !PluginController.running
                    onClicked: PluginController.configureMagick(modalRoot.magickPathInput, modalRoot.magickConcInput)
                }
            }
        }
    }
}
