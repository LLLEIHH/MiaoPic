// PreferencesAiTab.qml — 偏好设置：AI 模型配置中心（DPAPI 加密凭证 / 多协议服务商 / 能力槽位路由）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: aiTab
    spacing: 10

    property string selectedProviderId: AiMcpController.providers.length > 0
        ? String(AiMcpController.providers[0].id) : ""

    function currentProvider(): var {
        for (let i = 0; i < AiMcpController.providers.length; ++i) {
            if (String(AiMcpController.providers[i].id) === aiTab.selectedProviderId)
                return AiMcpController.providers[i]
        }
        return AiMcpController.providers.length > 0 ? AiMcpController.providers[0] : null
    }

    function syncEditorFromProvider(): void {
        const p = aiTab.currentProvider()
        if (!p) return
        aiTab.selectedProviderId = String(p.id)
        nameInput.text = String(p.name || "")
        urlInput.text = String(p.baseUrl || "")
        modelInput.text = String(p.defaultModel || "")
        protoValue = String(p.protocol || "openai-compatible")
        enabledFlag = Boolean(p.enabled)
        apiKeyInput.text = ""
    }

    property string protoValue: "openai-compatible"
    property bool enabledFlag: true

    Component.onCompleted: {
        AiMcpController.loadConfig()
        AiMcpController.refreshComfyTemplates()
        aiTab.syncEditorFromProvider()
    }

    Connections {
        target: AiMcpController
        function onConfigChanged(): void {
            if (aiTab.selectedProviderId.length === 0 && AiMcpController.providers.length > 0) {
                aiTab.selectedProviderId = String(AiMcpController.providers[0].id)
            }
            aiTab.syncEditorFromProvider()
        }
    }

    // 0. E2 本地多模态视觉推理 Sidecar、硬件自动档位推荐、两档按需模型包与显存礼仪
    PreferencesLocalAiSection {
        Layout.fillWidth: true
    }

    Rectangle {
        Layout.fillWidth: true
        implicitHeight: 1
        color: Theme.borderSubtle
    }

    // 1. 模型服务商选择与新增
    MSettingsRow {
        title: "AI 模型服务商"
        description: "API Key 仅在本机加密保存，不参与同步"

        MButton {
            text: "+ 新增"
            compact: true
            onClicked: AiMcpController.addProvider("自定义 OpenAI 兼容", "openai-compatible", "https://api.openai.com/v1", "gpt-4.1-mini")
        }

        footer: [
            Flow {
                Layout.fillWidth: true
                spacing: 6

                Repeater {
                    model: AiMcpController.providers
                    delegate: MButton {
                        id: provChip
                        required property var modelData
                        readonly property bool isSel: String(provChip.modelData.id) === aiTab.selectedProviderId
                        text: String(provChip.modelData.name) + (provChip.modelData.hasApiKey ? " ●" : "")
                        compact: true
                        variant: "default"
                        active: provChip.isSel
                        onClicked: {
                            aiTab.selectedProviderId = String(provChip.modelData.id)
                            aiTab.syncEditorFromProvider()
                        }
                    }
                }
            }
        ]
    }

    // 2. 当前选中服务商详情编辑卡
    Rectangle {
        Layout.fillWidth: true
        implicitHeight: editCol.implicitHeight + 24
        radius: Theme.radiusSm
        color: Theme.isDark ? "#18FFFFFF" : "#120F172A"
        border.width: 1
        border.color: Theme.isDark ? "#26FFFFFF" : "#220F172A"

        ColumnLayout {
            id: editCol
            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
            spacing: 8

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                MText {
                    text: "显示名称"
                    Layout.preferredWidth: 88
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
                MTextField {
                    id: nameInput
                    Layout.fillWidth: true
                    placeholder: "如：DeepSeek / Ollama / Gemini"
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                MText {
                    text: "协议类型"
                    Layout.preferredWidth: 88
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
                MOptionChipsRow {
                    model: [
                        { id: "openai-compatible", label: "OpenAI 兼容 / Ollama" },
                        { id: "gemini", label: "Gemini" },
                        { id: "anthropic", label: "Anthropic" },
                        { id: "comfyui", label: "ComfyUI" }
                    ]
                    currentValue: aiTab.protoValue
                    onSelected: (v) => { aiTab.protoValue = String(v) }
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                MText {
                    text: "Base URL"
                    Layout.preferredWidth: 88
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
                MTextField {
                    id: urlInput
                    Layout.fillWidth: true
                    placeholder: "https://api.openai.com/v1 或 http://127.0.0.1:11434/v1"
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                MText {
                    text: "默认模型"
                    Layout.preferredWidth: 88
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
                MTextField {
                    id: modelInput
                    Layout.fillWidth: true
                    placeholder: "如：gemini-2.5-flash / gpt-4.1-mini / qwen2.5vl:7b"
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                MText {
                    text: "API Key"
                    Layout.preferredWidth: 88
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
                MTextField {
                    id: apiKeyInput
                    Layout.fillWidth: true
                    secret: true
                    placeholder: (aiTab.currentProvider() && aiTab.currentProvider().hasApiKey)
                        ? "已保存（留空保持不变）"
                        : "本地服务可留空"
                }
                MButton {
                    visible: Boolean(aiTab.currentProvider() && aiTab.currentProvider().hasApiKey)
                    text: "清除"
                    compact: true
                    onClicked: AiMcpController.clearProviderApiKey(aiTab.selectedProviderId)
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 8

                MButton {
                    text: AiMcpController.testingProvider ? "测试中..." : "测试连接"
                    compact: true
                    enabled: !AiMcpController.testingProvider && aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.saveProvider(
                            aiTab.selectedProviderId, nameInput.text, aiTab.protoValue,
                            urlInput.text, modelInput.text, aiTab.enabledFlag, apiKeyInput.text
                        )
                        apiKeyInput.text = ""
                        AiMcpController.testProvider(aiTab.selectedProviderId)
                    }
                }
                MButton {
                    text: "保存配置"
                    variant: "primary"
                    compact: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.saveProvider(
                            aiTab.selectedProviderId, nameInput.text, aiTab.protoValue,
                            urlInput.text, modelInput.text, aiTab.enabledFlag, apiKeyInput.text
                        )
                        apiKeyInput.text = ""
                    }
                }
                Item { Layout.fillWidth: true }
                MButton {
                    visible: aiTab.selectedProviderId.indexOf("custom-") === 0
                    text: "删除"
                    variant: "danger"
                    compact: true
                    onClicked: AiMcpController.removeProvider(aiTab.selectedProviderId)
                }
            }

            MText {
                visible: AiMcpController.lastTestSummary.length > 0
                Layout.fillWidth: true
                text: AiMcpController.lastTestSummary
                color: AiMcpController.lastTestOk ? Theme.statusOk : Theme.statusBusy
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }
    }

    // 3. 任务能力槽位快捷绑定（将当前选中的服务商绑定为 VLM / LLM / Embedding 槽位）
    MSettingsRow {
        title: "模型用途分配"
        description: "看图: " + String((AiMcpController.slotsConfig.vlm && AiMcpController.slotsConfig.vlm.model) || "未设置")
            + " · 对话: " + String((AiMcpController.slotsConfig.llm && AiMcpController.slotsConfig.llm.model) || "未设置")
            + " · 搜图: " + String((AiMcpController.slotsConfig.embedding && AiMcpController.slotsConfig.embedding.model) || "未设置")
            + " · 生图: " + String((AiMcpController.slotsConfig.imageGen && AiMcpController.slotsConfig.imageGen.model) || "未设置")

        footer: [
            Flow {
                Layout.fillWidth: true
                spacing: 6
                MButton {
                    text: "设为看图模型"
                    compact: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.setSlotBinding("vlm", aiTab.selectedProviderId, modelInput.text, 1024)
                        AppShellController.showToast("已设为看图模型", "ok")
                    }
                }
                MButton {
                    text: "设为对话模型"
                    compact: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.setSlotBinding("llm", aiTab.selectedProviderId, modelInput.text, 1024)
                        AppShellController.showToast("已设为对话模型", "ok")
                    }
                }
                MButton {
                    text: "设为搜图向量"
                    compact: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.setSlotBinding("embedding", aiTab.selectedProviderId, modelInput.text, 1024)
                        AppShellController.showToast("已设为搜图向量模型", "ok")
                    }
                }
                MButton {
                    text: "设为云端生图"
                    compact: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.setSlotBinding("imageGen", aiTab.selectedProviderId, modelInput.text, 1024)
                        AppShellController.showToast("已设为云端生图模型", "ok")
                    }
                }
                MButton {
                    text: "设为 ComfyUI"
                    compact: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.setSlotBinding("comfyui", aiTab.selectedProviderId, "", 1024)
                        AppShellController.showToast("已设为 ComfyUI 服务", "ok")
                    }
                }
            }
        ]
    }

    // 3b. ComfyUI 工作流模板注册表
    MSettingsRow {
        title: "ComfyUI 工作流模板"
        description: "支持导入 ComfyUI 导出的 API JSON 工作流"

        MButton {
            text: comfyImportBox.visible ? "收起" : "+ 导入模板"
            compact: true
            onClicked: comfyImportBox.visible = !comfyImportBox.visible
        }

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 6

                ColumnLayout {
                    id: comfyImportBox
                    visible: false
                    Layout.fillWidth: true
                    spacing: 6

                    MTextField {
                        id: comfyTplName
                        Layout.fillWidth: true
                        placeholder: "模板名称（如：Flux 重绘 / 一键抠图）"
                    }
                    MTextField {
                        id: comfyTplJson
                        Layout.fillWidth: true
                        placeholder: "粘贴 ComfyUI API JSON 内容..."
                    }
                    RowLayout {
                        Layout.fillWidth: true
                        Item { Layout.fillWidth: true }
                        MButton {
                            text: "导入模板"
                            variant: "primary"
                            compact: true
                            enabled: comfyTplJson.text.trim().length > 0
                            onClicked: {
                                AiMcpController.importComfyTemplate(comfyTplName.text, "general", "", comfyTplJson.text)
                                comfyTplName.text = ""
                                comfyTplJson.text = ""
                                comfyImportBox.visible = false
                            }
                        }
                    }
                }

                Repeater {
                    model: AiMcpController.comfyTemplates
                    delegate: Rectangle {
                        id: tplCard
                        required property var modelData
                        Layout.fillWidth: true
                        implicitHeight: 36
                        radius: Theme.radiusXs
                        color: "transparent"
                        border.width: 1
                        border.color: Theme.isDark ? "#22FFFFFF" : "#1D0F172A"

                        RowLayout {
                            anchors { fill: parent; leftMargin: 10; rightMargin: 8 }
                            spacing: 8
                            MText {
                                Layout.fillWidth: true
                                text: String(tplCard.modelData.name) + (tplCard.modelData.isBuiltin ? "（内置）" : "")
                                color: Theme.textEmphasis
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                            MButton {
                                visible: !Boolean(tplCard.modelData.isBuiltin)
                                text: "删除"
                                compact: true
                                variant: "danger"
                                onClicked: AiMcpController.deleteComfyTemplate(String(tplCard.modelData.id))
                            }
                        }
                    }
                }
            }
        ]
    }

    // 4. 语义向量索引管理
    MSettingsRow {
        title: "以文搜图索引"
        description: "已索引 " + Number(AiMcpController.semanticStats.indexedAssets || 0)
            + " / " + Number(AiMcpController.semanticStats.totalAssets || 0)
            + " 项 · 搜索栏输入「?描述」即可语义搜图"

        RowLayout {
            spacing: 6
            MButton {
                text: AiMcpController.aiTaskRunning ? "更新中..." : "更新索引"
                variant: "primary"
                compact: true
                enabled: LibraryController.libraryOpen && !LibraryController.readOnly && !AiMcpController.aiTaskRunning
                onClicked: AiMcpController.buildSemanticIndex([])
            }
            MButton {
                text: "刷新"
                compact: true
                onClicked: AiMcpController.refreshSemanticStats()
            }
        }
    }

    // 5. 批量安全确认阈值
    MSettingsRow {
        title: "批量操作确认阈值"
        description: "AI 单次修改超过该数量时，先弹窗确认"

        MOptionChipsRow {
            model: [
                { id: 10, label: "10 项" },
                { id: 20, label: "20 项" },
                { id: 50, label: "50 项" },
                { id: 100, label: "100 项" }
            ]
            currentValue: Number(AiMcpController.limitsConfig.maxBatchItemsWithoutConfirm || 20)
            onSelected: (v) => { AiMcpController.setBatchConfirmThreshold(Number(v)) }
        }
    }
}
