// AiChatSidebar.qml — Monolith Glass 右侧内置 AI 对话侧边栏（复用统一工具层 + 选区/白板上下文 + 一键撤销）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: sidebarRoot

    property Item backdropSource: null
    property var selectedAssetIds: []
    property bool attachImages: true

    signal requestOpenAiSettings()

    GlassSurface {
        anchors.fill: parent
        backdropSource: sidebarRoot.backdropSource
        tintColor: Theme.glassDrawer
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusLg
        enableShadow: true
    }

    ColumnLayout {
        anchors { fill: parent; margins: 12 }
        spacing: 8

        // 1. 顶部标题栏 + 会话操作 + 关闭按钮
        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            MIcon { name: "smart"; size: 16; color: Theme.accentText }
            MText {
                text: "AI 视觉助手"
                color: Theme.textEmphasis
                fontSize: Theme.fontSizeMd
                fontWeight: Theme.weightEmphasis
                Layout.fillWidth: true
                elideRight: true
            }
            MButton {
                text: "+ 新对话"
                compact: true
                onClicked: AiMcpController.createChatSession("新对话")
            }
            MIconButton {
                iconName: "settings"
                iconSize: 15
                buttonSize: 26
                tooltipText: "AI 模型与槽位设置"
                onClicked: sidebarRoot.requestOpenAiSettings()
            }
            MIconButton {
                iconName: "close"
                iconSize: 14
                buttonSize: 26
                tooltipText: "收起 AI 侧边栏"
                onClicked: AiMcpController.setChatSidebarOpen(false)
            }
        }

        // 2. 会话快速切换条（存在多个历史会话时显示）
        Flickable {
            visible: AiMcpController.chatSessions.length > 1
            Layout.fillWidth: true
            implicitHeight: 28
            contentWidth: sessRow.implicitWidth
            clip: true

            Row {
                id: sessRow
                spacing: 4
                Repeater {
                    model: AiMcpController.chatSessions
                    delegate: MButton {
                        id: sessBtn
                        required property var modelData
                        readonly property bool isCur: String(sessBtn.modelData.id) === AiMcpController.activeSessionId
                        text: String(sessBtn.modelData.title || "对话")
                        compact: true
                        variant: "default"
                        active: sessBtn.isCur
                        onClicked: AiMcpController.selectChatSession(String(sessBtn.modelData.id))
                    }
                }
            }
        }

        // 3. 后台批量视觉/语义任务进度条
        Rectangle {
            visible: AiMcpController.aiTaskRunning
            Layout.fillWidth: true
            implicitHeight: taskCol.implicitHeight + 14
            radius: Theme.radiusSm
            color: Theme.accentSoft
            border.width: 1
            border.color: Theme.accentRing

            ColumnLayout {
                id: taskCol
                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 10; rightMargin: 8 }
                spacing: 4

                RowLayout {
                    Layout.fillWidth: true
                    MText {
                        Layout.fillWidth: true
                        text: AiMcpController.aiTaskLabel + " (" + AiMcpController.aiTaskDone + "/" + Math.max(1, AiMcpController.aiTaskTotal) + ")"
                        color: Theme.accentText
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightEmphasis
                        elideRight: true
                    }
                    MButton {
                        text: "中止"
                        compact: true
                        variant: "danger"
                        onClicked: AiMcpController.cancelAiTask()
                    }
                }
                MText {
                    visible: AiMcpController.aiTaskCurrentItem.length > 0
                    Layout.fillWidth: true
                    text: AiMcpController.aiTaskCurrentItem
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }
        }

        // 4. 对话消息流
        ListView {
            id: msgList
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            spacing: 8
            model: AiMcpController.chatMessages
            onCountChanged: Qt.callLater(() => msgList.positionViewAtEnd())

            // 空状态引导卡片
            ColumnLayout {
                visible: msgList.count === 0
                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; margins: 8 }
                spacing: 8

                MText {
                    Layout.fillWidth: true
                    text: "直接对话操作你的素材库与白板"
                    color: Theme.textEmphasis
                    fontSize: Theme.fontSizeSm
                    fontWeight: Theme.weightEmphasis
                    horizontalAlignment: Text.AlignHCenter
                }
                MText {
                    Layout.fillWidth: true
                    text: "支持选中图片看图分析、批量打标与 OCR、添加空间图钉批注、反推提示词，或让 AI 挑图自动新建并排版白板。"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    wrap: true
                    horizontalAlignment: Text.AlignHCenter
                }
                MText {
                    Layout.fillWidth: true
                    text: "语义索引进度：" + Number(AiMcpController.semanticStats.indexedAssets || 0)
                        + " / " + Number(AiMcpController.semanticStats.totalAssets || 0)
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    horizontalAlignment: Text.AlignHCenter
                }
            }

            delegate: Rectangle {
                id: msgBubble
                required property var modelData
                readonly property bool isUser: String(msgBubble.modelData.role) === "user"
                readonly property var traces: msgBubble.modelData.toolCalls || []
                readonly property string batchId: String(msgBubble.modelData.batchId || "")

                width: msgList.width
                implicitHeight: bubbleCol.implicitHeight + 18
                radius: Theme.radiusSm
                color: msgBubble.isUser
                    ? Theme.accentSoft
                    : (Theme.isDark ? "#1CFFFFFF" : "#120F172A")
                border.width: 1
                border.color: msgBubble.isUser
                    ? Theme.accentRing
                    : (Theme.isDark ? "#24FFFFFF" : "#1E0F172A")

                ColumnLayout {
                    id: bubbleCol
                    anchors { left: parent.left; right: parent.right; top: parent.top; margins: 9 }
                    spacing: 6

                    MText {
                        text: msgBubble.isUser ? "你" : "MiaoPic AI"
                        color: msgBubble.isUser ? Theme.accentText : Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightEmphasis
                    }

                    // 工具调用轨迹胶囊
                    Flow {
                        visible: msgBubble.traces.length > 0
                        Layout.fillWidth: true
                        spacing: 4
                        Repeater {
                            model: msgBubble.traces
                            delegate: Rectangle {
                                id: traceChip
                                required property var modelData
                                implicitWidth: trTxt.implicitWidth + 12
                                implicitHeight: 20
                                radius: 10
                                color: traceChip.modelData.ok
                                    ? (Theme.isDark ? "#2822C55E" : "#2016A34A")
                                    : Theme.dangerSoft
                                MText {
                                    id: trTxt
                                    anchors.centerIn: parent
                                    text: (traceChip.modelData.ok ? "✓ " : "✕ ") + String(traceChip.modelData.toolName || "")
                                    fontFamily: Theme.fontMono
                                    fontSize: 10
                                    color: traceChip.modelData.ok ? Theme.statusOk : Theme.statusError
                                }
                            }
                        }
                    }

                    TextEdit {
                        Layout.fillWidth: true
                        text: String(msgBubble.modelData.content || "")
                        color: Theme.textPrimary
                        font.family: Theme.fontUi
                        font.pixelSize: Theme.fontSizeSm
                        wrapMode: TextEdit.Wrap
                        readOnly: true
                        selectByMouse: true
                    }

                    // 本轮产生写库变更时提供原位一键撤销
                    RowLayout {
                        visible: msgBubble.batchId.length > 0
                        Layout.fillWidth: true
                        MText {
                            Layout.fillWidth: true
                            text: "批次 " + msgBubble.batchId.slice(0, 10) + "..."
                            color: Theme.textMuted
                            fontFamily: Theme.fontMono
                            fontSize: 10
                        }
                        MButton {
                            text: "撤销本次改动"
                            compact: true
                            enabled: !LibraryController.readOnly
                            onClicked: AiMcpController.undoBatch(msgBubble.batchId)
                        }
                    }
                }
            }
        }

        // 5. 思考/工具执行实时状态提示
        MText {
            visible: AiMcpController.chatBusy
            Layout.fillWidth: true
            text: "● " + (AiMcpController.chatStatusText.length > 0 ? AiMcpController.chatStatusText : "AI 思考中...")
            color: Theme.accentText
            fontSize: Theme.fontSizeXs
            elideRight: true
        }

        // 6. 快捷视觉动作胶囊（一键触发 VLM 打标+OCR / 图钉批注 / 反推 Prompt / 语义索引）
        Flow {
            Layout.fillWidth: true
            spacing: 5

            MButton {
                text: "打标 + OCR"
                compact: true
                enabled: !AiMcpController.aiTaskRunning && !LibraryController.readOnly
                onClicked: AiMcpController.runVisionBatch("tag_ocr", sidebarRoot.selectedAssetIds)
            }
            MButton {
                text: "图钉批注"
                compact: true
                enabled: !AiMcpController.aiTaskRunning && !LibraryController.readOnly
                onClicked: AiMcpController.runVisionBatch("pins", sidebarRoot.selectedAssetIds)
            }
            MButton {
                text: "反推提示词"
                compact: true
                enabled: !AiMcpController.aiTaskRunning && !LibraryController.readOnly
                onClicked: AiMcpController.runVisionBatch("reverse_prompt", sidebarRoot.selectedAssetIds)
            }
            MButton {
                text: "更新语义索引"
                compact: true
                enabled: !AiMcpController.aiTaskRunning && !LibraryController.readOnly
                onClicked: AiMcpController.buildSemanticIndex([])
            }
            MButton {
                text: genPanel.visible ? "收起生图" : "生图 / ComfyUI"
                compact: true
                variant: "default"
                active: genPanel.visible
                enabled: !LibraryController.readOnly
                onClicked: {
                    genPanel.visible = !genPanel.visible
                    if (genPanel.visible) AiMcpController.refreshComfyTemplates()
                }
            }
        }

        // 6b. M3 快捷生图 / ComfyUI 面板（自动血缘溯源 + 白板自动落位）
        Rectangle {
            id: genPanel
            visible: false
            Layout.fillWidth: true
            implicitHeight: genCol.implicitHeight + 16
            radius: Theme.radiusSm
            color: Theme.isDark ? "#1EFFFFFF" : "#140F172A"
            border.width: 1
            border.color: Theme.borderSubtle

            property string genEngine: "comfyui"
            property string genWorkflowId: "builtin.comfy.txt2img"

            ColumnLayout {
                id: genCol
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 8 }
                spacing: 6

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    MOptionChipsRow {
                        model: [
                            { id: "comfyui", label: "ComfyUI 模板" },
                            { id: "cloud", label: "云端生图 API" }
                        ]
                        currentValue: genPanel.genEngine
                        onSelected: (v) => { genPanel.genEngine = String(v) }
                    }
                    Item { Layout.fillWidth: true }
                    MText {
                        text: BoardController.boardOpen ? "产物自动落位白板" : "产物入库记录血缘"
                        color: Theme.textMuted
                        fontSize: 10
                    }
                }

                Flow {
                    visible: genPanel.genEngine === "comfyui" && AiMcpController.comfyTemplates.length > 0
                    Layout.fillWidth: true
                    spacing: 4
                    Repeater {
                        model: AiMcpController.comfyTemplates
                        delegate: MButton {
                            id: wfChip
                            required property var modelData
                            text: String(wfChip.modelData.name)
                            compact: true
                            variant: "default"
                            active: String(wfChip.modelData.id) === genPanel.genWorkflowId
                            onClicked: genPanel.genWorkflowId = String(wfChip.modelData.id)
                        }
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    MTextField {
                        id: genPromptInput
                        Layout.fillWidth: true
                        placeholder: "输入生图提示词（选中素材自动作为参考图）..."
                    }
                    MButton {
                        text: AiMcpController.generatingImage ? "生成中..." : "生成"
                        variant: "primary"
                        compact: true
                        enabled: !AiMcpController.generatingImage && genPromptInput.text.trim().length > 0
                        onClicked: {
                            AiMcpController.generateImage(
                                genPanel.genEngine,
                                genPanel.genWorkflowId,
                                genPromptInput.text,
                                "",
                                sidebarRoot.selectedAssetIds,
                                BoardController.boardOpen
                            )
                        }
                    }
                }
            }
        }

        // 7. 实时上下文附着条 + 输入区
        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            MText {
                Layout.fillWidth: true
                text: BoardController.boardOpen
                    ? ("上下文：白板「" + BoardController.boardName + "」")
                    : (sidebarRoot.selectedAssetIds.length > 0
                        ? ("上下文：已选 " + sidebarRoot.selectedAssetIds.length + " 张素材")
                        : "上下文：当前素材库")
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                elideRight: true
            }
            MButton {
                text: sidebarRoot.attachImages ? "✓ 附带看图" : "仅传元信息"
                compact: true
                variant: "default"
                active: sidebarRoot.attachImages
                onClicked: sidebarRoot.attachImages = !sidebarRoot.attachImages
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            MTextField {
                id: chatInput
                Layout.fillWidth: true
                placeholder: "问 AI 找图、整理标签、或自动搭建白板..."
                enabled: !AiMcpController.chatBusy
                onAccepted: {
                    const q = chatInput.text.trim()
                    if (q.length > 0 && !AiMcpController.chatBusy) {
                        chatInput.text = ""
                        AiMcpController.sendChatMessage(q, sidebarRoot.attachImages)
                    }
                }
            }
            MButton {
                text: AiMcpController.chatBusy ? "..." : "发送"
                variant: "primary"
                compact: true
                enabled: !AiMcpController.chatBusy && chatInput.text.trim().length > 0
                onClicked: {
                    const q = chatInput.text.trim()
                    chatInput.text = ""
                    AiMcpController.sendChatMessage(q, sidebarRoot.attachImages)
                }
            }
        }
    }
}
