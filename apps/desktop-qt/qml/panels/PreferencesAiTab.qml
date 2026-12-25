// PreferencesAiTab.qml — 偏好设置：AI 模型配置中心（DPAPI 加密凭证 / 多协议服务商 / 能力槽位路由）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: aiTab
    spacing: 0

    property string selectedProviderId: AiMcpController.providers.length > 0
        ? String(AiMcpController.providers[0].id) : ""
    readonly property bool isBuiltinProvider: aiTab.selectedProviderId === "openai-compatible"
        || aiTab.selectedProviderId === "ollama-local"
        || aiTab.selectedProviderId === "gemini-native"
        || aiTab.selectedProviderId === "comfyui-local"
    property bool _selectAddedProvider: false
    property int _prevProviderCount: 0

    function currentProvider(): var {
        for (let i = 0; i < AiMcpController.providers.length; ++i) {
            if (String(AiMcpController.providers[i].id) === aiTab.selectedProviderId)
                return AiMcpController.providers[i]
        }
        return AiMcpController.providers.length > 0 ? AiMcpController.providers[0] : null
    }

    function defaultEndpointForProtocol(proto: string): var {
        switch (proto) {
        case "gemini":
            return { url: "https://generativelanguage.googleapis.com/v1beta", model: "gemini-2.5-flash" }
        case "anthropic":
            return { url: "https://api.anthropic.com/v1", model: "claude-sonnet-4-5" }
        case "comfyui":
            return { url: "http://127.0.0.1:8188", model: "" }
        default:
            return { url: "https://api.openai.com/v1", model: "gpt-4.1-mini" }
        }
    }

    function applyCustomProtocol(nextProto: string): void {
        const prevDefaults = aiTab.defaultEndpointForProtocol(aiTab.protoValue)
        const nextDefaults = aiTab.defaultEndpointForProtocol(nextProto)
        aiTab.protoValue = nextProto
        const curUrl = urlInput.text.trim()
        if (curUrl.length === 0 || curUrl === prevDefaults.url) {
            urlInput.text = nextDefaults.url
        }
        const curModel = modelInput.text.trim()
        if (curModel.length === 0 || curModel === prevDefaults.model) {
            modelInput.text = nextDefaults.model
        }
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
            if (aiTab._selectAddedProvider && AiMcpController.providers.length > aiTab._prevProviderCount) {
                aiTab._selectAddedProvider = false
                aiTab.selectedProviderId = String(AiMcpController.providers[AiMcpController.providers.length - 1].id)
            } else if (aiTab.selectedProviderId.length === 0 && AiMcpController.providers.length > 0) {
                aiTab.selectedProviderId = String(AiMcpController.providers[0].id)
            }
            aiTab.syncEditorFromProvider()
        }
    }

    // 0. E2 本地多模态视觉推理 Sidecar、硬件自动档位推荐、两档按需模型包与显存礼仪
    PreferencesLocalAiSection {
        Layout.fillWidth: true
    }

    // 分组：在线与自定义 API
    MText {
        Layout.leftMargin: 4
        Layout.topMargin: 20
        Layout.bottomMargin: 2
        text: "在线与自定义 API"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    // 1. 模型服务商选择与新增
    MSettingsRow {
        title: "AI 模型服务"

        MButton {
            text: "+ 添加"
            variant: "ghost"
            compact: true
            pill: true
            onClicked: {
                aiTab._prevProviderCount = AiMcpController.providers.length
                aiTab._selectAddedProvider = true
                AiMcpController.addProvider("自定义服务", "openai-compatible", "https://api.openai.com/v1", "gpt-4.1-mini")
            }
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
                        pill: true
                        variant: "default"
                        active: provChip.isSel
                        onClicked: {
                            aiTab._selectAddedProvider = false
                            aiTab.selectedProviderId = String(provChip.modelData.id)
                            aiTab.syncEditorFromProvider()
                        }
                    }
                }
            }
        ]
    }

    // 2. 当前选中服务商详情编辑区
    Rectangle {
        Layout.fillWidth: true
        Layout.topMargin: 10
        Layout.bottomMargin: 8
        implicitHeight: editCol.implicitHeight + 32
        radius: Theme.radiusCard
        color: Theme.bgSurfaceSubtle
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            id: editCol
            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 16 }
            spacing: 10

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                MText {
                    text: "名称"
                    Layout.preferredWidth: 76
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
                visible: aiTab.selectedProviderId.length > 0 && !aiTab.isBuiltinProvider
                Layout.fillWidth: true
                spacing: 8
                MText {
                    text: "接口类型"
                    Layout.preferredWidth: 76
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
                MOptionChipsRow {
                    model: [
                        { id: "openai-compatible", label: "OpenAI 兼容" },
                        { id: "gemini", label: "Gemini" },
                        { id: "anthropic", label: "Anthropic" },
                        { id: "comfyui", label: "ComfyUI" }
                    ]
                    currentValue: aiTab.protoValue
                    onSelected: (v) => aiTab.applyCustomProtocol(String(v))
                }
                Item { Layout.fillWidth: true }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                MText {
                    text: "接口地址"
                    Layout.preferredWidth: 76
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
                    text: "模型名称"
                    Layout.preferredWidth: 76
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
                    Layout.preferredWidth: 76
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
                MTextField {
                    id: apiKeyInput
                    Layout.fillWidth: true
                    secret: true
                    placeholder: (aiTab.currentProvider() && aiTab.currentProvider().hasApiKey)
                        ? "已保存（留空不变）"
                        : "本地服务可不填"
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
                    text: "保存"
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

    // 3. 任务能力槽位快捷绑定
    MSettingsRow {
        title: "默认用途"
        description: "看图：" + String((AiMcpController.slotsConfig.vlm && AiMcpController.slotsConfig.vlm.model) || "未设置")
            + " · 对话：" + String((AiMcpController.slotsConfig.llm && AiMcpController.slotsConfig.llm.model) || "未设置")
            + " · 搜图：" + String((AiMcpController.slotsConfig.embedding && AiMcpController.slotsConfig.embedding.model) || "未设置")
            + " · 生图：" + String((AiMcpController.slotsConfig.imageGen && AiMcpController.slotsConfig.imageGen.model) || "未设置")

        footer: [
            Flow {
                Layout.fillWidth: true
                spacing: 6
                MButton {
                    text: "用于看图"
                    compact: true
                    pill: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.setSlotBinding("vlm", aiTab.selectedProviderId, modelInput.text, 1024)
                        AppShellController.showToast("已设为看图模型", "ok")
                    }
                }
                MButton {
                    text: "用于对话"
                    compact: true
                    pill: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.setSlotBinding("llm", aiTab.selectedProviderId, modelInput.text, 1024)
                        AppShellController.showToast("已设为对话模型", "ok")
                    }
                }
                MButton {
                    text: "用于搜图"
                    compact: true
                    pill: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.setSlotBinding("embedding", aiTab.selectedProviderId, modelInput.text, 1024)
                        AppShellController.showToast("已设为搜图模型", "ok")
                    }
                }
                MButton {
                    text: "用于生图"
                    compact: true
                    pill: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.setSlotBinding("imageGen", aiTab.selectedProviderId, modelInput.text, 1024)
                        AppShellController.showToast("已设为生图模型", "ok")
                    }
                }
                MButton {
                    text: "用于 ComfyUI"
                    compact: true
                    pill: true
                    enabled: aiTab.selectedProviderId.length > 0
                    onClicked: {
                        AiMcpController.setSlotBinding("comfyui", aiTab.selectedProviderId, "", 1024)
                        AppShellController.showToast("已设为 ComfyUI 服务", "ok")
                    }
                }
            }
        ]
    }

    // 3b. ComfyUI 工作流模板
    MSettingsRow {
        showDivider: false
        title: "ComfyUI 工作流"
        description: "导入从 ComfyUI 导出的 API 工作流（JSON）"

        MButton {
            text: comfyImportBox.visible ? "收起" : "+ 导入"
            variant: "ghost"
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
                        placeholder: "工作流名称（如：Flux 重绘 / 一键抠图）"
                    }
                    MTextField {
                        id: comfyTplJson
                        Layout.fillWidth: true
                        placeholder: "粘贴工作流 JSON 内容..."
                    }
                    RowLayout {
                        Layout.fillWidth: true
                        Item { Layout.fillWidth: true }
                        MButton {
                            text: "保存"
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
                        implicitHeight: 40
                        radius: Theme.radiusSm
                        color: tplHover.hovered ? Theme.bgHover : "transparent"
                        border.width: 0

                        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                        HoverHandler { id: tplHover }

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

    // 分组：云端索引与安全
    MText {
        Layout.leftMargin: 4
        Layout.topMargin: 18
        Layout.bottomMargin: 2
        text: "云端索引与安全"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    // 4. 云端语义搜图索引
    MSettingsRow {
        title: "云端以文搜图"
        description: "已索引 " + Number(AiMcpController.semanticStats.indexedAssets || 0)
            + " / " + Number(AiMcpController.semanticStats.totalAssets || 0)
            + " 项，搜索栏输入「?描述」即可找图"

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
                variant: "ghost"
                compact: true
                onClicked: AiMcpController.refreshSemanticStats()
            }
        }
    }

    // 5. 批量安全确认阈值
    MSettingsRow {
        showDivider: false
        title: "批量修改前确认"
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
