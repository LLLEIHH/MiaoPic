// InspectorAiMetaPanel.qml — E1 检查器：结构化 AI 参数、LoRA、C2PA 版权溯源与素材叠入口
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: panelRoot

    property string assetId: ""
    property var aiMeta: null
    property var stackInfo: null
    property bool readOnly: false

    readonly property bool hasAiMeta: panelRoot.aiMeta !== null && panelRoot.aiMeta !== undefined
    readonly property string provenance: hasAiMeta && panelRoot.aiMeta.provenanceType ? String(panelRoot.aiMeta.provenanceType) : "unknown"
    readonly property string generator: hasAiMeta && panelRoot.aiMeta.generator ? String(panelRoot.aiMeta.generator) : ""
    readonly property string baseModel: hasAiMeta && panelRoot.aiMeta.baseModel ? String(panelRoot.aiMeta.baseModel) : ""
    readonly property string positivePrompt: hasAiMeta && panelRoot.aiMeta.positivePrompt ? String(panelRoot.aiMeta.positivePrompt) : ""
    readonly property string negativePrompt: hasAiMeta && panelRoot.aiMeta.negativePrompt ? String(panelRoot.aiMeta.negativePrompt) : ""
    readonly property string sampler: hasAiMeta && panelRoot.aiMeta.sampler ? String(panelRoot.aiMeta.sampler) : ""
    readonly property string seed: hasAiMeta && panelRoot.aiMeta.seed ? String(panelRoot.aiMeta.seed) : ""
    readonly property string ocrText: hasAiMeta && panelRoot.aiMeta.ocrText ? String(panelRoot.aiMeta.ocrText) : ""
    readonly property var loras: (hasAiMeta && panelRoot.aiMeta.loras) ? panelRoot.aiMeta.loras : []
    readonly property string c2paRaw: hasAiMeta && panelRoot.aiMeta.c2paJson ? String(panelRoot.aiMeta.c2paJson) : ""
    readonly property bool hasStack: panelRoot.stackInfo !== null && panelRoot.stackInfo !== undefined && Number(panelRoot.stackInfo.itemCount || 0) > 1

    readonly property var provenanceOptions: [
        { id: "unknown", label: "未标记" },
        { id: "ai_generated", label: "AI 生成" },
        { id: "original_commercial", label: "商用原片" },
        { id: "reference_only", label: "仅参考" }
    ]

    function parseC2paSummary(): string {
        if (panelRoot.c2paRaw.length === 0) return ""
        try {
            const obj = JSON.parse(panelRoot.c2paRaw)
            const parts = []
            if (obj.claimGenerator) parts.push(String(obj.claimGenerator))
            if (obj.digitalSourceType) parts.push(String(obj.digitalSourceType))
            return parts.length > 0 ? parts.join(" · ") : "含 C2PA 内容凭证"
        } catch (e) {
            return "含 C2PA 内容凭证"
        }
    }

    Layout.fillWidth: true
    Layout.minimumWidth: 0
    spacing: 10

    // 素材叠放卡片（当素材属于某叠时置顶展示）
    Rectangle {
        visible: panelRoot.hasStack
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: stackRow.implicitHeight + 14
        radius: Theme.radiusSm
        color: Theme.accentSoft
        border.width: 1
        border.color: Theme.accentRing

        RowLayout {
            id: stackRow
            anchors { fill: parent; margins: 7 }
            spacing: 6
            ColumnLayout {
                Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 2
                MText {
                    Layout.fillWidth: true; elideRight: true
                    text: (panelRoot.stackInfo && panelRoot.stackInfo.kind === "lineage" ? "衍生血缘叠" : "素材叠")
                        + " · " + Number(panelRoot.stackInfo ? panelRoot.stackInfo.itemCount : 0) + " 项"
                    color: Theme.accentText; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis
                }
                MText {
                    visible: panelRoot.stackInfo && panelRoot.stackInfo.title && String(panelRoot.stackInfo.title).length > 0
                    Layout.fillWidth: true; elideRight: true
                    text: panelRoot.stackInfo ? String(panelRoot.stackInfo.title || "") : ""
                    color: Theme.textSecondary; fontSize: Theme.fontSizeXs
                }
            }
            MButton {
                text: "展开叠放"; compact: true; variant: "primary"
                onClicked: if (panelRoot.stackInfo && panelRoot.stackInfo.id) AiMcpController.openStackDrawer(String(panelRoot.stackInfo.id))
            }
        }
    }

    // 标题行 + 补扫按钮
    RowLayout {
        Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 6
        MText {
            Layout.fillWidth: true; Layout.minimumWidth: 0; elideRight: true
            text: "AI 参数与版权溯源"
            color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis
        }
        MButton {
            text: AiMcpController.aiMetaRescanning ? "解析中..." : "重新解析"
            compact: true; variant: "ghost"
            enabled: !panelRoot.readOnly && !AiMcpController.aiMetaRescanning && panelRoot.assetId.length > 0
            onClicked: AiMcpController.rescanAiMetadata([panelRoot.assetId])
        }
    }

    // 版权/来源快捷切换胶囊
    Flow {
        Layout.fillWidth: true
        spacing: 4
        Repeater {
            model: panelRoot.provenanceOptions
            delegate: Rectangle {
                id: pChip
                required property var modelData
                readonly property bool active: panelRoot.provenance === String(pChip.modelData.id)
                implicitWidth: pLbl.implicitWidth + 14
                implicitHeight: 22
                radius: 11
                color: active ? Theme.accentSoft : (pMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                border.width: 0
                MText {
                    id: pLbl
                    anchors.centerIn: parent
                    text: String(pChip.modelData.label)
                    color: pChip.active ? Theme.accentText : Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                }
                MouseArea {
                    id: pMouse
                    anchors.fill: parent; hoverEnabled: true
                    enabled: !panelRoot.readOnly && panelRoot.assetId.length > 0
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    onClicked: AiMcpController.setAssetProvenance(panelRoot.assetId, String(pChip.modelData.id))
                }
            }
        }
    }

    // C2PA 凭证徽条
    Rectangle {
        visible: panelRoot.c2paRaw.length > 0
        Layout.fillWidth: true; Layout.minimumWidth: 0
        implicitHeight: c2paText.implicitHeight + 10
        radius: Theme.radiusXs
        color: Theme.bgSurfaceSubtle
        border.width: 1; border.color: Theme.accentRing
        MText {
            id: c2paText
            anchors { fill: parent; margins: 5 }
            text: "C2PA · " + panelRoot.parseC2paSummary()
            color: Theme.accentText; fontSize: Theme.fontSizeXs; wrap: true
        }
    }

    // 生成器 / 模型 / 采样参数摘要
    ColumnLayout {
        visible: panelRoot.generator.length > 0 || panelRoot.baseModel.length > 0 || panelRoot.seed.length > 0
        Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 4

        Flow {
            Layout.fillWidth: true; spacing: 4
            MPill { visible: panelRoot.generator.length > 0; label: panelRoot.generator.toUpperCase(); active: true }
            MPill {
                visible: panelRoot.baseModel.length > 0
                label: panelRoot.baseModel
                onClicked: LibraryController.setSearchQuery("MODEL=" + panelRoot.baseModel)
            }
            MPill { visible: panelRoot.sampler.length > 0; label: panelRoot.sampler }
            MPill { visible: panelRoot.hasAiMeta && panelRoot.aiMeta && panelRoot.aiMeta.steps !== undefined && panelRoot.aiMeta.steps !== null; label: (panelRoot.aiMeta && panelRoot.aiMeta.steps !== undefined && panelRoot.aiMeta.steps !== null) ? ("Steps " + String(panelRoot.aiMeta.steps)) : "" }
            MPill { visible: panelRoot.hasAiMeta && panelRoot.aiMeta && panelRoot.aiMeta.cfgScale !== undefined && panelRoot.aiMeta.cfgScale !== null; label: (panelRoot.aiMeta && panelRoot.aiMeta.cfgScale !== undefined && panelRoot.aiMeta.cfgScale !== null) ? ("CFG " + String(panelRoot.aiMeta.cfgScale)) : "" }
            MPill { visible: panelRoot.seed.length > 0; label: "Seed " + panelRoot.seed }
        }
    }

    // LoRA 列表（点击按 LORA= 检索）
    ColumnLayout {
        visible: panelRoot.loras.length > 0
        Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 4
        MText { text: "LoRA (" + panelRoot.loras.length + ")"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
        Flow {
            Layout.fillWidth: true; spacing: 4
            Repeater {
                model: panelRoot.loras
                delegate: MPill {
                    id: lPill
                    required property var modelData
                    label: String(lPill.modelData.name) + " · " + Number(lPill.modelData.weight || 1).toFixed(2)
                    onClicked: LibraryController.setSearchQuery("LORA=" + String(lPill.modelData.name))
                }
            }
        }
    }

    // 正向提示词预览与一键复制
    ColumnLayout {
        visible: panelRoot.positivePrompt.length > 0
        Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 3
        RowLayout {
            Layout.fillWidth: true
            MText { Layout.fillWidth: true; text: "正向提示词"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
            MButton {
                text: "复制"; compact: true; variant: "ghost"
                onClicked: OrganizeController.copyTextToClipboard(panelRoot.positivePrompt, "正向提示词")
            }
        }
        Rectangle {
            Layout.fillWidth: true; implicitHeight: Math.min(120, promptTxt.implicitHeight + 20)
            radius: Theme.radiusXs; color: Theme.bgSurfaceSubtle; border.width: 0
            clip: true
            MText {
                id: promptTxt
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 10 }
                text: panelRoot.positivePrompt
                color: Theme.textBody; fontSize: Theme.fontSizeXs; wrap: true
            }
        }
    }

    // OCR 图内文字
    ColumnLayout {
        visible: panelRoot.ocrText.length > 0
        Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 3
        RowLayout {
            Layout.fillWidth: true
            MText { Layout.fillWidth: true; text: "OCR 图内文字"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
            MButton {
                text: "复制"; compact: true; variant: "ghost"
                onClicked: OrganizeController.copyTextToClipboard(panelRoot.ocrText, "OCR 文本")
            }
        }
        Rectangle {
            Layout.fillWidth: true; implicitHeight: Math.min(96, ocrTxt.implicitHeight + 20)
            radius: Theme.radiusXs; color: Theme.bgSurfaceSubtle; border.width: 0
            clip: true
            MText {
                id: ocrTxt
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 10 }
                text: panelRoot.ocrText
                color: Theme.textBody; fontSize: Theme.fontSizeXs; wrap: true
            }
        }
    }
}
