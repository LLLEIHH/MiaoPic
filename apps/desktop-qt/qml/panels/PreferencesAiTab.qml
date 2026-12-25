// PreferencesAiTab.qml — 偏好设置：AI 配置中心（大模型 API / 本地离线 AI / 整理与安全）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: aiTab
    spacing: 0

    // 二级分区：models（大模型 API）| local（本地离线 AI）| tools（整理与安全）
    property string activeSection: "models"

    property string selectedProviderId: AiMcpController.providers.length > 0
        ? String(AiMcpController.providers[0].id) : ""
    readonly property bool isBuiltinProvider: aiTab.selectedProviderId === "openai-compatible"
        || aiTab.selectedProviderId === "ollama-local"
        || aiTab.selectedProviderId === "gemini-native"
        || aiTab.selectedProviderId === "comfyui-local"
    readonly property bool isComfyProvider: aiTab.protoValue === "comfyui"
    readonly property bool isOllamaProvider: aiTab.selectedProviderId === "ollama-local"

    property string protoValue: "openai-compatible"
    property bool enabledFlag: true
    property string testedProviderId: ""
    property string editingSlotKey: ""
    property bool comfySectionExpanded: false
    property bool comfyImportExpanded: false
    property bool _selectAddedProvider: false
    property int _prevProviderCount: 0

    readonly property var slotDefinitions: [
        {
            key: "vlm",
            title: "看图与打标",
            hint: "自动打标、生成画面描述、AI 侧边栏带图提问",
            comfyOnly: false,
            modelPlaceholder: "如：gemini-helium / gpt-5.6-luna / qwen3-vl:8b"
        },
        {
            key: "llm",
            title: "文字对话",
            hint: "AI 侧边栏聊天、自然语言筛选与批量整理指令",
            comfyOnly: false,
            modelPlaceholder: "如：gpt-5.6-luna / gemini-helium / deepseek-chat"
        },
        {
            key: "embedding",
            title: "云端以文搜图",
            hint: "云端文本向量化（需填向量模型，本地免费搜图见「本地离线 AI」）",
            comfyOnly: false,
            modelPlaceholder: "如：text-embedding-3-small / gemini-embedding-001"
        },
        {
            key: "imageGen",
            title: "云端生图",
            hint: "AI 文生图与参考图重绘",
            comfyOnly: false,
            modelPlaceholder: "如：gemini-3.1-flash-image"
        },
        {
            key: "comfyui",
            title: "ComfyUI 工作流",
            hint: "调用本机或局域网 ComfyUI 节点工作流生图、抠图与修图",
            comfyOnly: true,
            modelPlaceholder: ""
        }
    ]

    function currentProvider(): var {
        for (let i = 0; i < AiMcpController.providers.length; ++i) {
            if (String(AiMcpController.providers[i].id) === aiTab.selectedProviderId)
                return AiMcpController.providers[i]
        }
        return AiMcpController.providers.length > 0 ? AiMcpController.providers[0] : null
    }

    function providerById(pid: string): var {
        for (let i = 0; i < AiMcpController.providers.length; ++i) {
            if (String(AiMcpController.providers[i].id) === pid)
                return AiMcpController.providers[i]
        }
        return null
    }

    function providerNameById(pid: string): string {
        const p = aiTab.providerById(pid)
        return p ? String(p.name || pid) : pid
    }

    function protocolLabel(proto: string): string {
        if (proto === "gemini") return "Gemini 原生协议"
        if (proto === "comfyui") return "ComfyUI 接口"
        return "OpenAI 兼容协议"
    }

    function providerGuideText(): string {
        if (aiTab.selectedProviderId === "ollama-local") {
            return "连接本机 Ollama 服务（无需 API Key），请先拉取视觉或对话模型，例如 qwen3-vl:8b。"
        }
        if (aiTab.selectedProviderId === "gemini-native") {
            return "连接 Google Gemini 原生接口，支持看图、对话、向量与生图，在 Google AI Studio 获取 API Key。"
        }
        if (aiTab.protoValue === "comfyui") {
            return "连接本机或局域网 ComfyUI 服务，无需填写模型名称或 API Key，生图任务通过下方「ComfyUI 工作流模板」驱动。"
        }
        if (aiTab.selectedProviderId === "openai-compatible") {
            return "兼容 OpenAI、DeepSeek、智谱、硅基流动、OneAPI 等标准 /v1 接口，修改接口地址与模型名即可接入。"
        }
        if (aiTab.protoValue === "gemini") {
            return "自定义 Gemini 协议接口，可用于兼容反代地址或多账号独立配置。"
        }
        return "自定义 OpenAI 兼容接口，可用于中转站、LM Studio、vLLM 或其他自建大模型服务。"
    }

    function urlPlaceholderForCurrent(): string {
        if (aiTab.selectedProviderId === "ollama-local") return "http://127.0.0.1:11434/v1"
        if (aiTab.protoValue === "gemini") return "https://generativelanguage.googleapis.com/v1beta"
        if (aiTab.protoValue === "comfyui") return "http://127.0.0.1:8188"
        return "https://api.openai.com/v1"
    }

    function modelPlaceholderForCurrent(): string {
        if (aiTab.selectedProviderId === "ollama-local") return "如：qwen3-vl:8b / gemma4:e4b"
        if (aiTab.protoValue === "gemini") return "如：gemini-helium / gemini-4-neon"
        return "如：gpt-5.6-luna / gpt-5.6-terra / deepseek-chat"
    }

    function defaultEndpointForProtocol(proto: string): var {
        switch (proto) {
        case "gemini":
            return { url: "https://generativelanguage.googleapis.com/v1beta", model: "gemini-helium" }
        case "comfyui":
            return { url: "http://127.0.0.1:8188", model: "" }
        default:
            return { url: "https://api.openai.com/v1", model: "gpt-5.6-luna" }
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
        if (nextProto === "comfyui") {
            if (curModel === prevDefaults.model) modelInput.text = ""
        } else if (curModel.length === 0 || curModel === prevDefaults.model) {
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
        aiTab.protoValue = String(p.protocol || "openai-compatible")
        aiTab.enabledFlag = Boolean(p.enabled)
        apiKeyInput.text = ""
    }

    function slotBinding(slotKey: string): var {
        const sc = AiMcpController.slotsConfig
        if (!sc || !sc[slotKey]) return null
        const b = sc[slotKey]
        if (!b || !b.providerId || String(b.providerId).trim().length === 0) return null
        return b
    }

    function slotDisplayText(slotKey: string): string {
        const b = aiTab.slotBinding(slotKey)
        if (!b) return "未配置"
        const pname = aiTab.providerNameById(String(b.providerId))
        const mdl = String(b.model || "").trim()
        return mdl.length > 0 ? (pname + " · " + mdl) : pname
    }

    function canAssignCurrentToSlot(comfyOnly: bool): bool {
        if (aiTab.selectedProviderId.length === 0) return false
        return comfyOnly ? aiTab.isComfyProvider : !aiTab.isComfyProvider
    }

    function assignCurrentToSlot(slotKey: string, slotTitle: string, comfyOnly: bool): void {
        if (!aiTab.canAssignCurrentToSlot(comfyOnly)) return
        const cur = aiTab.currentProvider()
        const pname = cur ? String(cur.name || aiTab.selectedProviderId) : aiTab.selectedProviderId
        const mdl = comfyOnly ? "" : (modelInput.text.trim() || String(cur ? (cur.defaultModel || "") : ""))
        AiMcpController.setSlotBinding(slotKey, aiTab.selectedProviderId, mdl, 1024)
        aiTab.editingSlotKey = ""
        AppShellController.showToast(
            mdl.length > 0
                ? ("已将「" + pname + " · " + mdl + "」设为" + slotTitle)
                : ("已将「" + pname + "」设为" + slotTitle),
            "ok"
        )
    }

    Component.onCompleted: {
        AiMcpController.loadConfig()
        AiMcpController.refreshComfyTemplates()
        AiMcpController.refreshSemanticStats()
        AiMcpController.refreshSuggestedTags("pending")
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

    // ═══════════════════════ 顶部二级分区导航 ═══════════════════════
    RowLayout {
        Layout.fillWidth: true
        Layout.topMargin: 4
        Layout.bottomMargin: 12
        spacing: 10

        MOptionChipsRow {
            model: [
                { id: "models", label: "大模型 API" },
                { id: "local",  label: "本地离线 AI" },
                {
                    id: "tools",
                    label: AiMcpController.suggestedTagCount > 0
                        ? ("整理与安全 (" + AiMcpController.suggestedTagCount + ")")
                        : "整理与安全"
                }
            ]
            currentValue: aiTab.activeSection
            onSelected: (v) => { aiTab.activeSection = String(v) }
        }

        Item { Layout.fillWidth: true }
    }

    // ═══════════════════════ 分区 1：大模型 API ═══════════════════════
    ColumnLayout {
        visible: aiTab.activeSection === "models"
        Layout.fillWidth: true
        spacing: 0

        // 顶部功能定位说明条
        Rectangle {
            Layout.fillWidth: true
            Layout.bottomMargin: 6
            implicitHeight: apiGuideLbl.implicitHeight + 20
            radius: Theme.radiusSm
            color: Theme.bgSurfaceSubtle

            MText {
                id: apiGuideLbl
                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                text: "配置在线或本机大模型（OpenAI 兼容、Ollama、Gemini、ComfyUI），并按用途分配给看图、对话、搜图或生图。API Key 使用 Windows DPAPI 本机加密保存。"
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }

        // 1. 服务商选择与详情编辑
        MSettingsRow {
            title: "模型服务商"
            description: "选择预设服务商填写参数，或添加自定义兼容接口（绿点表示已保存 API Key）"

            MButton {
                text: "+ 添加服务商"
                variant: "ghost"
                compact: true
                pill: true
                onClicked: {
                    aiTab._prevProviderCount = AiMcpController.providers.length
                    aiTab._selectAddedProvider = true
                    AiMcpController.addProvider("自定义服务", "openai-compatible", "https://api.openai.com/v1", "gpt-5.6-luna")
                }
            }

            footer: [
                Flow {
                    Layout.fillWidth: true
                    spacing: 6

                    Repeater {
                        model: AiMcpController.providers
                        delegate: Rectangle {
                            id: provChip
                            required property var modelData
                            readonly property bool isSel: String(provChip.modelData.id) === aiTab.selectedProviderId
                            readonly property bool hasKey: Boolean(provChip.modelData.hasApiKey)

                            implicitWidth: chipRow.implicitWidth + 20
                            implicitHeight: Theme.controlHeightSm
                            radius: Math.round(height * 0.5)
                            antialiasing: true
                            color: provChip.isSel
                                ? Theme.accentSoft
                                : (chipArea.pressed ? Theme.bgPressed : (chipArea.containsMouse ? Theme.bgHover : Theme.bgChip))
                            border.width: provChip.isSel ? 1 : 0
                            border.color: Theme.accentRing
                            scale: chipArea.pressed ? 0.97 : 1.0

                            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                            Behavior on scale { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }

                            RowLayout {
                                id: chipRow
                                anchors.centerIn: parent
                                spacing: 6

                                Rectangle {
                                    visible: provChip.hasKey
                                    Layout.alignment: Qt.AlignVCenter
                                    implicitWidth: 6
                                    implicitHeight: 6
                                    radius: 3
                                    color: Theme.statusOk
                                }

                                MText {
                                    Layout.alignment: Qt.AlignVCenter
                                    text: String(provChip.modelData.name || "")
                                    color: provChip.isSel ? Theme.accentText : (chipArea.containsMouse ? Theme.textPrimary : Theme.textBody)
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: provChip.isSel ? Theme.weightEmphasis : Theme.weightRegular
                                }
                            }

                            MouseArea {
                                id: chipArea
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    aiTab._selectAddedProvider = false
                                    aiTab.selectedProviderId = String(provChip.modelData.id)
                                    aiTab.editingSlotKey = ""
                                    aiTab.syncEditorFromProvider()
                                }
                            }
                        }
                    }
                },

                // 当前选中服务商编辑卡片
                Rectangle {
                    Layout.fillWidth: true
                    Layout.topMargin: 2
                    implicitHeight: editCol.implicitHeight + 30
                    radius: Theme.radiusCard
                    color: Theme.bgSurfaceSubtle
                    border.width: 1
                    border.color: Theme.borderSubtle

                    ColumnLayout {
                        id: editCol
                        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 15 }
                        spacing: 10

                        // 卡片顶栏：服务商类型标签 + 状态
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6

                            MPill {
                                label: aiTab.isBuiltinProvider ? "内置预设" : "自定义服务"
                                active: false
                            }
                            MPill {
                                label: aiTab.protocolLabel(aiTab.protoValue)
                                active: false
                            }
                            MPill {
                                visible: Boolean(aiTab.currentProvider() && aiTab.currentProvider().hasApiKey)
                                label: "已保存 API Key"
                                dotColor: Theme.statusOk
                                active: false
                            }
                            MPill {
                                visible: aiTab.isOllamaProvider || aiTab.isComfyProvider
                                label: "本机免密钥"
                                active: false
                            }
                            Item { Layout.fillWidth: true }
                        }

                        MText {
                            Layout.fillWidth: true
                            text: aiTab.providerGuideText()
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8
                            MText {
                                text: "显示名称"
                                Layout.preferredWidth: 68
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
                                text: "接口协议"
                                Layout.preferredWidth: 68
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                            }
                            MOptionChipsRow {
                                model: [
                                    { id: "openai-compatible", label: "OpenAI 兼容" },
                                    { id: "gemini", label: "Gemini" },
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
                                Layout.preferredWidth: 68
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                            }
                            MTextField {
                                id: urlInput
                                Layout.fillWidth: true
                                monospace: true
                                placeholder: aiTab.urlPlaceholderForCurrent()
                            }
                        }

                        RowLayout {
                            visible: !aiTab.isComfyProvider
                            Layout.fillWidth: true
                            spacing: 8
                            MText {
                                text: "默认模型"
                                Layout.preferredWidth: 68
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                            }
                            MTextField {
                                id: modelInput
                                Layout.fillWidth: true
                                monospace: true
                                placeholder: aiTab.modelPlaceholderForCurrent()
                            }
                        }

                        RowLayout {
                            visible: !aiTab.isComfyProvider
                            Layout.fillWidth: true
                            spacing: 8
                            MText {
                                text: "API Key"
                                Layout.preferredWidth: 68
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                            }
                            MTextField {
                                id: apiKeyInput
                                Layout.fillWidth: true
                                secret: true
                                placeholder: (aiTab.currentProvider() && aiTab.currentProvider().hasApiKey)
                                    ? "已加密保存（留空则保持不变）"
                                    : (aiTab.isOllamaProvider ? "本机 Ollama 可留空" : "输入 API Key（本机 DPAPI 加密存储）")
                            }
                            MButton {
                                visible: Boolean(aiTab.currentProvider() && aiTab.currentProvider().hasApiKey)
                                text: "清除密钥"
                                variant: "ghost"
                                compact: true
                                onClicked: AiMcpController.clearProviderApiKey(aiTab.selectedProviderId)
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            Layout.topMargin: 2
                            spacing: 8

                            MButton {
                                text: AiMcpController.testingProvider ? "测试中..." : "测试连接"
                                compact: true
                                enabled: !AiMcpController.testingProvider && aiTab.selectedProviderId.length > 0
                                onClicked: {
                                    aiTab.testedProviderId = aiTab.selectedProviderId
                                    AiMcpController.saveProvider(
                                        aiTab.selectedProviderId, nameInput.text, aiTab.protoValue,
                                        urlInput.text, aiTab.isComfyProvider ? "" : modelInput.text,
                                        aiTab.enabledFlag, aiTab.isComfyProvider ? "" : apiKeyInput.text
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
                                        urlInput.text, aiTab.isComfyProvider ? "" : modelInput.text,
                                        aiTab.enabledFlag, aiTab.isComfyProvider ? "" : apiKeyInput.text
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

                        // 测试结果仅在对应服务商下展示，避免串行误导
                        RowLayout {
                            visible: aiTab.testedProviderId === aiTab.selectedProviderId
                                && AiMcpController.lastTestSummary.length > 0
                            Layout.fillWidth: true
                            spacing: 7

                            Rectangle {
                                Layout.alignment: Qt.AlignVCenter
                                implicitWidth: 7
                                implicitHeight: 7
                                radius: 4
                                color: AiMcpController.testingProvider
                                    ? Theme.accent
                                    : (AiMcpController.lastTestOk ? Theme.statusOk : Theme.statusError)
                            }
                            MText {
                                Layout.fillWidth: true
                                text: AiMcpController.lastTestSummary
                                color: AiMcpController.testingProvider
                                    ? Theme.textSecondary
                                    : (AiMcpController.lastTestOk ? Theme.statusOk : Theme.statusError)
                                fontSize: Theme.fontSizeXs
                                wrap: true
                            }
                        }
                    }
                }
            ]
        }

        // 2. 功能模型分配（结构化 5 行槽位对照表 + 支持单独改模型与清空）
        MSettingsRow {
            title: "功能模型分配"
            description: "为各项 AI 能力指定默认服务商与模型；点击「设为当前」可快速应用上方选中的服务商"

            footer: [
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: slotsCol.implicitHeight + 12
                    radius: Theme.radiusCard
                    color: Theme.bgSurfaceSubtle
                    border.width: 1
                    border.color: Theme.borderSubtle

                    ColumnLayout {
                        id: slotsCol
                        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 6 }
                        spacing: 0

                        Repeater {
                            model: aiTab.slotDefinitions
                            delegate: ColumnLayout {
                                id: slotRow
                                required property var modelData
                                required property int index
                                readonly property string sKey: String(slotRow.modelData.key)
                                readonly property string sTitle: String(slotRow.modelData.title)
                                readonly property string sHint: String(slotRow.modelData.hint)
                                readonly property bool comfyOnly: Boolean(slotRow.modelData.comfyOnly)
                                readonly property var binding: aiTab.slotBinding(slotRow.sKey)
                                readonly property bool isBound: slotRow.binding !== null
                                readonly property bool canAssign: aiTab.canAssignCurrentToSlot(slotRow.comfyOnly)
                                readonly property bool editingModel: aiTab.editingSlotKey === slotRow.sKey

                                Layout.fillWidth: true
                                spacing: 0

                                Rectangle {
                                    visible: slotRow.index > 0
                                    Layout.fillWidth: true
                                    Layout.leftMargin: 10
                                    Layout.rightMargin: 10
                                    implicitHeight: 1
                                    color: Theme.borderSubtle
                                }

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    Layout.leftMargin: 10
                                    Layout.rightMargin: 10
                                    Layout.topMargin: 9
                                    Layout.bottomMargin: 9
                                    spacing: 6

                                    RowLayout {
                                        Layout.fillWidth: true
                                        spacing: 8

                                        ColumnLayout {
                                            Layout.fillWidth: true
                                            Layout.minimumWidth: 0
                                            spacing: 2

                                            RowLayout {
                                                Layout.fillWidth: true
                                                spacing: 6
                                                MText {
                                                    text: slotRow.sTitle
                                                    color: Theme.textPrimary
                                                    fontSize: Theme.fontSizeXs
                                                    fontWeight: Theme.weightEmphasis
                                                }
                                                Rectangle {
                                                    implicitWidth: Math.min(boundLbl.implicitWidth, 210) + 12
                                                    implicitHeight: 19
                                                    radius: 9
                                                    color: slotRow.isBound ? Theme.accentSoft : Theme.bgChip

                                                    MText {
                                                        id: boundLbl
                                                        anchors.centerIn: parent
                                                        text: aiTab.slotDisplayText(slotRow.sKey)
                                                        color: slotRow.isBound ? Theme.accentText : Theme.textMuted
                                                        fontSize: Theme.fontSizeXs
                                                        fontWeight: slotRow.isBound ? Theme.weightEmphasis : Theme.weightRegular
                                                        elideRight: true
                                                        width: Math.min(implicitWidth, 210)
                                                    }
                                                }
                                                Item { Layout.fillWidth: true }
                                            }

                                            MText {
                                                Layout.fillWidth: true
                                                text: slotRow.sHint
                                                color: Theme.textMuted
                                                fontSize: Theme.fontSizeXs
                                                wrap: true
                                            }
                                        }

                                        MButton {
                                            visible: slotRow.isBound && !slotRow.comfyOnly
                                            text: slotRow.editingModel ? "收起" : "改模型"
                                            variant: "ghost"
                                            compact: true
                                            onClicked: {
                                                if (slotRow.editingModel) {
                                                    aiTab.editingSlotKey = ""
                                                } else {
                                                    aiTab.editingSlotKey = slotRow.sKey
                                                    slotModelField.text = String(slotRow.binding.model || "")
                                                }
                                            }
                                        }

                                        MButton {
                                            text: "设为当前"
                                            variant: "default"
                                            compact: true
                                            pill: true
                                            enabled: slotRow.canAssign
                                            onClicked: aiTab.assignCurrentToSlot(slotRow.sKey, slotRow.sTitle, slotRow.comfyOnly)
                                        }

                                        MButton {
                                            visible: slotRow.isBound
                                            text: "清空"
                                            variant: "ghost"
                                            compact: true
                                            onClicked: {
                                                aiTab.editingSlotKey = ""
                                                AiMcpController.setSlotBinding(slotRow.sKey, "", "", 1024)
                                                AppShellController.showToast("已清空「" + slotRow.sTitle + "」配置", "info")
                                            }
                                        }
                                    }

                                    // 单槽位独立改模型（不覆盖服务商默认模型，适合单独指定 Embedding / ImageGen 模型）
                                    RowLayout {
                                        visible: slotRow.editingModel && slotRow.isBound
                                        Layout.fillWidth: true
                                        spacing: 6

                                        MTextField {
                                            id: slotModelField
                                            Layout.fillWidth: true
                                            monospace: true
                                            fieldHeight: 28
                                            placeholder: String(slotRow.modelData.modelPlaceholder || "输入该用途专用的模型名称")
                                            onAccepted: {
                                                const m = text.trim()
                                                if (m.length === 0 || !slotRow.binding) return
                                                AiMcpController.setSlotBinding(slotRow.sKey, String(slotRow.binding.providerId), m, 1024)
                                                aiTab.editingSlotKey = ""
                                                AppShellController.showToast("已更新「" + slotRow.sTitle + "」模型为 " + m, "ok")
                                            }
                                        }
                                        MButton {
                                            text: "应用"
                                            variant: "primary"
                                            compact: true
                                            enabled: slotModelField.text.trim().length > 0
                                            onClicked: {
                                                const m = slotModelField.text.trim()
                                                if (m.length === 0 || !slotRow.binding) return
                                                AiMcpController.setSlotBinding(slotRow.sKey, String(slotRow.binding.providerId), m, 1024)
                                                aiTab.editingSlotKey = ""
                                                AppShellController.showToast("已更新「" + slotRow.sTitle + "」模型为 " + m, "ok")
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            ]
        }

        // 3. 云端语义搜图索引
        MSettingsRow {
            title: "云端以文搜图索引"
            description: {
                const base = "已索引 " + Number(AiMcpController.semanticStats.indexedAssets || 0)
                    + " / " + Number(AiMcpController.semanticStats.totalAssets || 0)
                    + " 项 · 在搜索栏输入「?画面描述」即可语义搜图"
                return aiTab.slotBinding("embedding")
                    ? base
                    : (base + "（需先在上方配置「云端以文搜图」模型，或改用「本地离线 AI」免费搜图）")
            }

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

        // 4. ComfyUI 工作流模板（可折叠收纳）
        MSettingsRow {
            showDivider: false
            title: "ComfyUI 工作流模板"
            description: "已加载 " + AiMcpController.comfyTemplates.length
                + " 个模板 · 在 ComfyUI 设置开启 Dev Mode 后，用「Save (API Format)」导出 JSON 粘贴导入"

            RowLayout {
                spacing: 6
                MButton {
                    text: aiTab.comfyImportExpanded ? "取消导入" : "+ 导入"
                    variant: "ghost"
                    compact: true
                    onClicked: {
                        aiTab.comfyImportExpanded = !aiTab.comfyImportExpanded
                        if (aiTab.comfyImportExpanded) aiTab.comfySectionExpanded = true
                    }
                }
                MButton {
                    text: aiTab.comfySectionExpanded ? "收起列表" : "管理模板"
                    variant: "default"
                    compact: true
                    onClicked: aiTab.comfySectionExpanded = !aiTab.comfySectionExpanded
                }
            }

            footer: [
                ColumnLayout {
                    visible: aiTab.comfySectionExpanded || aiTab.comfyImportExpanded
                    Layout.fillWidth: true
                    spacing: 8

                    Rectangle {
                        visible: aiTab.comfyImportExpanded
                        Layout.fillWidth: true
                        implicitHeight: comfyImpCol.implicitHeight + 24
                        radius: Theme.radiusSm
                        color: Theme.bgSurfaceSubtle
                        border.width: 1
                        border.color: Theme.borderSubtle

                        ColumnLayout {
                            id: comfyImpCol
                            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                            spacing: 8

                            MTextField {
                                id: comfyTplName
                                Layout.fillWidth: true
                                placeholder: "模板名称（如：Flux 重绘 / 一键抠图 / 高清放大）"
                            }
                            MTextField {
                                id: comfyTplJson
                                Layout.fillWidth: true
                                monospace: true
                                placeholder: "粘贴从 ComfyUI 导出的 API JSON 内容..."
                            }
                            RowLayout {
                                Layout.fillWidth: true
                                Item { Layout.fillWidth: true }
                                MButton {
                                    text: "保存模板"
                                    variant: "primary"
                                    compact: true
                                    enabled: comfyTplJson.text.trim().length > 0
                                    onClicked: {
                                        AiMcpController.importComfyTemplate(comfyTplName.text, "general", "", comfyTplJson.text)
                                        comfyTplName.text = ""
                                        comfyTplJson.text = ""
                                        aiTab.comfyImportExpanded = false
                                    }
                                }
                            }
                        }
                    }

                    ColumnLayout {
                        visible: aiTab.comfySectionExpanded
                        Layout.fillWidth: true
                        spacing: 4

                        MText {
                            visible: AiMcpController.comfyTemplates.length === 0
                            text: "暂无 ComfyUI 工作流模板"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }

                        Repeater {
                            model: AiMcpController.comfyTemplates
                            delegate: Rectangle {
                                id: tplCard
                                required property var modelData
                                Layout.fillWidth: true
                                implicitHeight: 38
                                radius: Theme.radiusSm
                                color: tplHover.hovered ? Theme.bgHover : Theme.bgSurfaceSubtle

                                Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                                HoverHandler { id: tplHover }

                                RowLayout {
                                    anchors { fill: parent; leftMargin: 12; rightMargin: 8 }
                                    spacing: 8
                                    MText {
                                        Layout.fillWidth: true
                                        text: String(tplCard.modelData.name || "")
                                        color: Theme.textEmphasis
                                        fontSize: Theme.fontSizeXs
                                        elideRight: true
                                    }
                                    MPill {
                                        visible: Boolean(tplCard.modelData.isBuiltin)
                                        label: "内置"
                                        active: false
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
                }
            ]
        }
    }

    // ═══════════════════════ 分区 2：本地离线 AI ═══════════════════════
    PreferencesLocalAiSection {
        visible: aiTab.activeSection === "local"
        Layout.fillWidth: true
    }

    // ═══════════════════════ 分区 3：整理与安全 ═══════════════════════
    ColumnLayout {
        visible: aiTab.activeSection === "tools"
        Layout.fillWidth: true
        spacing: 0

        Rectangle {
            Layout.fillWidth: true
            Layout.bottomMargin: 6
            implicitHeight: toolsGuideLbl.implicitHeight + 20
            radius: Theme.radiusSm
            color: Theme.bgSurfaceSubtle

            MText {
                id: toolsGuideLbl
                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                text: "设置 AI 批量整理素材时的安全护栏，并快速打开常用的 AI 辅助整理工作台（外部 MCP 客户端权限请前往左侧「MCP 服务」配置）。"
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }

        // 1. 批量修改前确认阈值
        MSettingsRow {
            title: "批量修改前确认"
            description: "AI 单次修改标签、评分或目录超过该数量时，先弹窗确认后再执行"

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

        // 2. 受控词表（新标签审核）
        MSettingsRow {
            title: "AI 新标签先审核再入库"
            description: !LibraryController.libraryOpen
                ? "请先打开素材库以设置当前库的标签审核策略"
                : (!AiMcpController.allowAiFreeTags
                    ? "已开启（推荐）：AI 识别出的新标签先进入下方「AI 建议标签审核」，不会直接污染标签库"
                    : "已关闭：AI 可直接在当前素材库自由创建新标签")

            MToggleSwitch {
                enabled: LibraryController.libraryOpen && !LibraryController.readOnly
                checked: !AiMcpController.allowAiFreeTags
                onToggled: (next) => AiMcpController.setAllowAiFreeTags(!next)
            }
        }

        // 3. 常用 AI 辅助整理工具入口
        MSettingsRow {
            showDivider: false
            title: "AI 辅助整理工具"
            description: LibraryController.libraryOpen
                ? "以下工具作用于当前打开的素材库，平时也可按 Ctrl+K 从命令面板快速呼出"
                : "请先打开一个素材库后再使用以下整理工具"

            footer: [
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: toolListCol.implicitHeight + 12
                    radius: Theme.radiusCard
                    color: Theme.bgSurfaceSubtle
                    border.width: 1
                    border.color: Theme.borderSubtle

                    ColumnLayout {
                        id: toolListCol
                        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 6 }
                        spacing: 0

                        // 工具 1：AI 建议标签审核
                        RowLayout {
                            Layout.fillWidth: true
                            Layout.margins: 10
                            spacing: 10
                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 2
                                RowLayout {
                                    spacing: 6
                                    MText {
                                        text: "AI 建议标签审核"
                                        color: Theme.textPrimary
                                        fontSize: Theme.fontSizeXs
                                        fontWeight: Theme.weightEmphasis
                                    }
                                    MPill {
                                        visible: AiMcpController.suggestedTagCount > 0
                                        label: AiMcpController.suggestedTagCount + " 项待审"
                                        active: true
                                    }
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: "审核 AI 推荐的新标签，支持采纳入库、合并映射到已有标签或忽略"
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }
                            }
                            MButton {
                                text: "打开"
                                variant: AiMcpController.suggestedTagCount > 0 ? "primary" : "default"
                                compact: true
                                pill: true
                                enabled: LibraryController.libraryOpen
                                onClicked: AiMcpController.setSuggestedTagsModalOpen(true)
                            }
                        }

                        Rectangle { Layout.fillWidth: true; Layout.leftMargin: 10; Layout.rightMargin: 10; implicitHeight: 1; color: Theme.borderSubtle }

                        // 工具 2：近似废片选优
                        RowLayout {
                            Layout.fillWidth: true
                            Layout.margins: 10
                            spacing: 10
                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 2
                                MText {
                                    text: "近似废片选优"
                                    color: Theme.textPrimary
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightEmphasis
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: "扫描连拍或 AI 抽卡的相似图变体，对比清晰度并快速叠放精选（不删原文件）"
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }
                            }
                            MButton {
                                text: "打开"
                                variant: "default"
                                compact: true
                                pill: true
                                enabled: LibraryController.libraryOpen
                                onClicked: AiMcpController.setCullingModalOpen(true)
                            }
                        }

                        Rectangle { Layout.fillWidth: true; Layout.leftMargin: 10; Layout.rightMargin: 10; implicitHeight: 1; color: Theme.borderSubtle }

                        // 工具 3：多模态参考包
                        RowLayout {
                            Layout.fillWidth: true
                            Layout.margins: 10
                            spacing: 10
                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 2
                                MText {
                                    text: "多模态参考包"
                                    color: Theme.textPrimary
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightEmphasis
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: "将风格或角色参考图与提示词打包管理，支持导出拼图或直接发往 ComfyUI"
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }
                            }
                            MButton {
                                text: "打开"
                                variant: "default"
                                compact: true
                                pill: true
                                enabled: LibraryController.libraryOpen
                                onClicked: AiMcpController.openReferencePackModal("")
                            }
                        }

                        Rectangle { Layout.fillWidth: true; Layout.leftMargin: 10; Layout.rightMargin: 10; implicitHeight: 1; color: Theme.borderSubtle }

                        // 工具 4：外部目录自动入库
                        RowLayout {
                            Layout.fillWidth: true
                            Layout.margins: 10
                            spacing: 10
                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 2
                                MText {
                                    text: "外部目录自动入库"
                                    color: Theme.textPrimary
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightEmphasis
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: "监听 ComfyUI / A1111 等生图软件的输出目录，新图自动收录并解析生成参数"
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }
                            }
                            MButton {
                                text: "打开"
                                variant: "default"
                                compact: true
                                pill: true
                                enabled: LibraryController.libraryOpen
                                onClicked: AiMcpController.setWatchInboxModalOpen(true)
                            }
                        }
                    }
                }
            ]
        }
    }
}
