pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

/// 单个已安装插件卡片（支持启停、动作执行/中止、声明式设置编辑、数据清理与第三方插件卸载）。
Rectangle {
    id: pCard

    property var pluginData: ({})
    property var selectedAssetIds: []

    property bool settingsExpanded: false
    property bool uninstallConfirmOpen: false
    property var draftSettings: ({})

    readonly property string pid: String(pluginData.id || "")
    readonly property string pName: String(pluginData.name || pid)
    readonly property bool pOfficial: pluginData.official === true
    readonly property bool pEnabled: pluginData.enabled !== false
    readonly property bool pResolved: pluginData.entryResolved === true
    readonly property string pEntryError: pluginData.entryError ? String(pluginData.entryError) : ""
    readonly property string pRuntimeLabel: {
        const rt = pluginData.runtime ? String(pluginData.runtime) : "native"
        if (rt === "python") return "Python"
        if (rt === "node") return "Node.js"
        return "Native"
    }
    readonly property var pPerms: pluginData.permissions ? pluginData.permissions : []
    readonly property var pActions: pluginData.actions ? pluginData.actions : []
    readonly property var pSettings: pluginData.settings ? pluginData.settings : []
    readonly property var pSearchFields: pluginData.searchFields ? pluginData.searchFields : []
    readonly property bool isThisRunning: PluginController.running && PluginController.runningPluginId === pCard.pid

    function syncDraftSettings(): void {
        const vals = pluginData && pluginData.settingValues ? pluginData.settingValues : ({})
        const next = ({})
        for (let i = 0; i < pSettings.length; ++i) {
            const def = pSettings[i]
            const k = String(def.key)
            next[k] = (vals && vals[k] !== undefined) ? vals[k] : def.default
        }
        pCard.draftSettings = next
    }

    function setDraftValue(key: string, val: var): void {
        const next = Object.assign({}, pCard.draftSettings)
        next[key] = val
        pCard.draftSettings = next
    }

    Component.onCompleted: syncDraftSettings()
    onPluginDataChanged: if (!settingsExpanded) syncDraftSettings()

    Layout.fillWidth: true
    implicitHeight: cardCol.implicitHeight + 18
    radius: Theme.radiusMd
    color: Theme.bgCanvas
    border.width: 1
    border.color: pCard.pEnabled ? Theme.borderSubtle : Theme.borderDivider

    ColumnLayout {
        id: cardCol
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.margins: 10
        spacing: 6

        // 顶行：名称、版本、来源/运行时/状态徽章、操作按钮
        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            MText {
                text: pCard.pName
                color: Theme.textEmphasis
                fontSize: Theme.fontSizeMd
                fontWeight: Theme.weightEmphasis
                elideRight: true
            }

            MPill {
                label: "v" + String(pCard.pluginData.version || "1.0.0")
            }

            MPill {
                label: pCard.pOfficial ? "官方" : ("第三方 · " + pCard.pRuntimeLabel)
            }

            MPill {
                label: pCard.pResolved ? (pCard.pEnabled ? "已就绪" : "已停用") : "缺少组件"
                active: pCard.pResolved && pCard.pEnabled
            }

            Item { Layout.fillWidth: true }

            MButton {
                visible: pCard.pSettings.length > 0
                text: pCard.settingsExpanded ? "收起设置" : "设置"
                compact: true
                active: pCard.settingsExpanded
                onClicked: {
                    if (!pCard.settingsExpanded) pCard.syncDraftSettings()
                    pCard.settingsExpanded = !pCard.settingsExpanded
                }
            }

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

            MButton {
                visible: !pCard.pOfficial
                text: "卸载"
                compact: true
                variant: "danger"
                enabled: !PluginController.importing && !pCard.isThisRunning
                onClicked: pCard.uninstallConfirmOpen = !pCard.uninstallConfirmOpen
            }
        }

        // 描述与诊断错误
        MText {
            Layout.fillWidth: true
            visible: String(pCard.pluginData.description || "").length > 0
            text: String(pCard.pluginData.description || "")
            color: Theme.textSecondary
            fontSize: Theme.fontSizeXs
            maxLines: 2
        }

        MText {
            Layout.fillWidth: true
            visible: !pCard.pResolved && pCard.pEntryError.length > 0
            text: "未就绪：" + pCard.pEntryError
            color: Theme.statusBusy
            fontSize: Theme.fontSizeXs
            wrap: true
        }

        // Omni-Bar 搜索字段徽章（若有）
        RowLayout {
            Layout.fillWidth: true
            visible: pCard.pSearchFields.length > 0
            spacing: 4

            MText {
                text: "搜索指令："
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
            }

            Flow {
                Layout.fillWidth: true
                spacing: 4

                Repeater {
                    model: pCard.pSearchFields
                    delegate: Rectangle {
                        id: sfPill
                        required property var modelData
                        implicitWidth: sfTxt.implicitWidth + 10
                        implicitHeight: 19
                        radius: 4
                        color: Theme.bgChip
                        border.width: 1
                        border.color: Theme.borderDivider

                        MText {
                            id: sfTxt
                            anchors.centerIn: parent
                            text: String(sfPill.modelData.fieldKey || "") + " (" + String(sfPill.modelData.label || "") + ")"
                            color: Theme.syntaxText
                            fontSize: Theme.fontSizeXs
                        }
                    }
                }
            }
        }

        // 权限标签 + 动作触发按钮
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

            MButton {
                visible: pCard.isThisRunning
                text: "中止"
                compact: true
                variant: "danger"
                onClicked: PluginController.cancelRunningAction()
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
                        pCard.selectedAssetIds,
                        ({}),
                        "pluginManager"
                    )
                }
            }
        }

        // 内联卸载确认条（仅第三方插件）
        Rectangle {
            Layout.fillWidth: true
            visible: pCard.uninstallConfirmOpen && !pCard.pOfficial
            implicitHeight: uninstRow.implicitHeight + 12
            radius: Theme.radiusSm
            color: Theme.bgElevated
            border.width: 1
            border.color: Theme.statusError

            RowLayout {
                id: uninstRow
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.verticalCenter: parent.verticalCenter
                anchors.leftMargin: 10
                anchors.rightMargin: 10
                spacing: 8

                MText {
                    Layout.fillWidth: true
                    text: "确认卸载「" + pCard.pName + "」并清理其在当前素材库中的隔离数据？"
                    color: Theme.statusError
                    fontSize: Theme.fontSizeXs
                    wrap: true
                }

                MButton {
                    text: "取消"
                    compact: true
                    variant: "ghost"
                    onClicked: pCard.uninstallConfirmOpen = false
                }

                MButton {
                    text: "确认卸载"
                    compact: true
                    variant: "danger"
                    onClicked: {
                        pCard.uninstallConfirmOpen = false
                        PluginController.uninstallPlugin(pCard.pid, true)
                    }
                }
            }
        }

        // 声明式插件设置面板
        Rectangle {
            Layout.fillWidth: true
            visible: pCard.settingsExpanded && pCard.pSettings.length > 0
            implicitHeight: setCol.implicitHeight + 16
            radius: Theme.radiusSm
            color: Theme.bgElevated
            border.width: 1
            border.color: Theme.borderDivider

            ColumnLayout {
                id: setCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 8
                spacing: 8

                Repeater {
                    model: pCard.pSettings
                    delegate: RowLayout {
                        id: sRow
                        required property var modelData
                        readonly property string sKey: String(sRow.modelData.key || "")
                        readonly property string sType: String(sRow.modelData.type || "string")
                        readonly property var sVal: pCard.draftSettings[sRow.sKey]

                        Layout.fillWidth: true
                        spacing: 8

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 1

                            MText {
                                text: String(sRow.modelData.title || sRow.sKey)
                                color: Theme.textBody
                                fontSize: Theme.fontSizeXs
                                fontWeight: Theme.weightEmphasis
                            }

                            MText {
                                visible: String(sRow.modelData.description || "").length > 0
                                Layout.fillWidth: true
                                text: String(sRow.modelData.description || "")
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                        }

                        // Boolean 开关
                        MButton {
                            visible: sRow.sType === "boolean"
                            text: Boolean(sRow.sVal) ? "已开启" : "已关闭"
                            compact: true
                            active: Boolean(sRow.sVal)
                            onClicked: pCard.setDraftValue(sRow.sKey, !Boolean(sRow.sVal))
                        }

                        // Select 选项组
                        RowLayout {
                            visible: sRow.sType === "select"
                            spacing: 4
                            Repeater {
                                model: sRow.modelData.options ? sRow.modelData.options : []
                                delegate: MButton {
                                    id: selOpt
                                    required property string modelData
                                    text: selOpt.modelData
                                    compact: true
                                    active: String(sRow.sVal || "") === selOpt.modelData
                                    onClicked: pCard.setDraftValue(sRow.sKey, selOpt.modelData)
                                }
                            }
                        }

                        // String / Secret / Number 输入框
                        Rectangle {
                            visible: sRow.sType === "string" || sRow.sType === "secret" || sRow.sType === "number"
                            implicitWidth: sRow.sType === "number" ? 96 : 190
                            implicitHeight: 26
                            radius: Theme.radiusXs
                            color: Theme.bgCanvas
                            border.width: 1
                            border.color: sField.activeFocus ? Theme.accentRing : Theme.borderSubtle

                            TextInput {
                                id: sField
                                anchors.fill: parent
                                anchors.leftMargin: 8
                                anchors.rightMargin: 8
                                verticalAlignment: TextInput.AlignVCenter
                                echoMode: sRow.sType === "secret" ? TextInput.Password : TextInput.Normal
                                text: sRow.sVal !== undefined && sRow.sVal !== null ? String(sRow.sVal) : ""
                                onTextEdited: {
                                    if (sRow.sType === "number") {
                                        const n = Number(text)
                                        if (!isNaN(n)) pCard.setDraftValue(sRow.sKey, n)
                                    } else {
                                        pCard.setDraftValue(sRow.sKey, text)
                                    }
                                }
                                selectByMouse: true
                                color: Theme.textBody
                                selectionColor: Theme.textSelectionBg
                                selectedTextColor: Theme.textSelectionFg
                                font.family: Theme.monoFamily
                                font.pixelSize: Theme.fontSizeXs
                                font.variableAxes: Theme.fontAxesRegular
                                clip: true
                            }
                        }
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    MText {
                        Layout.fillWidth: true
                        text: LibraryController.readOnly ? "只读模式不可保存设置" : "设置将隔离保存至当前素材库"
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                    }

                    MButton {
                        text: "保存设置"
                        compact: true
                        variant: "primary"
                        enabled: !LibraryController.readOnly
                        onClicked: PluginController.savePluginSettings(pCard.pid, pCard.draftSettings)
                    }
                }
            }
        }
    }
}
