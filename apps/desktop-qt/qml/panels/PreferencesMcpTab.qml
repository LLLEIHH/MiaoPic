// PreferencesMcpTab.qml — 偏好设置：混合形态 MCP Server 控制台、分级权限、一键客户端配置与操作撤销
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: mcpTab
    spacing: 0

    function permBool(key: string, fallback: bool): bool {
        const p = AiMcpController.mcpPermissions
        if (!p || p[key] === undefined) return fallback
        return Boolean(p[key])
    }

    function togglePerm(key: string, nextVal: bool): void {
        const p = Object.assign({
            read: true,
            organize: true,
            board: true,
            generateExport: false,
            maxBatchItemsWithoutConfirm: Number(AiMcpController.limitsConfig.maxBatchItemsWithoutConfirm || 20),
            allowedExportDirs: []
        }, AiMcpController.mcpPermissions || {})
        p[key] = nextVal
        AiMcpController.updateMcpSettings(AiMcpController.mcpPort, AiMcpController.mcpAutoStart, p)
    }

    Component.onCompleted: {
        AiMcpController.loadConfig()
        AiMcpController.refreshBatches()
        AiMcpController.refreshProposals("pending")
        AiMcpController.refreshSuggestedTags("pending")
    }

    // 分组：MCP 服务与接入
    MText {
        Layout.leftMargin: 4
        Layout.topMargin: 4
        Layout.bottomMargin: 2
        text: "MCP 服务与接入"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    // 1. 本地 MCP 服务启停与状态
    MSettingsRow {
        title: "本地 MCP 服务"
        description: AiMcpController.mcpRunning
            ? ("已开启 · " + AiMcpController.mcpEndpoint + "（外部 AI 工具可连接）")
            : "未开启 · 仅允许本机连接"

        RowLayout {
            spacing: 10
            MToggleSwitch {
                compact: true
                label: "启动自启"
                labelPosition: "left"
                checked: AiMcpController.mcpAutoStart
                onToggled: (next) => AiMcpController.updateMcpSettings(
                    AiMcpController.mcpPort,
                    next,
                    AiMcpController.mcpPermissions
                )
            }
            MToggleSwitch {
                checked: AiMcpController.mcpRunning
                onToggled: (next) => {
                    if (next) AiMcpController.startMcpServer()
                    else AiMcpController.stopMcpServer()
                }
            }
        }
    }

    // 2. 客户端一键接入配置
    MSettingsRow {
        showDivider: false
        title: "连接外部 AI 工具"
        description: "复制配置到 Cursor、Claude 等工具，即可读写本素材库"

        RowLayout {
            spacing: 6
            MButton {
                text: "复制 HTTP 配置"
                variant: "primary"
                compact: true
                onClicked: AiMcpController.copyHttpMcpConfig()
            }
            MButton {
                text: "复制 Stdio 配置"
                compact: true
                onClicked: AiMcpController.copyStdioMcpConfig()
            }
            MButton {
                text: "重置密钥"
                variant: "ghost"
                compact: true
                onClicked: AiMcpController.rotateMcpToken()
            }
        }

        footer: [
            Rectangle {
                Layout.fillWidth: true
                implicitHeight: tokCol.implicitHeight + 24
                radius: Theme.radiusXs
                color: Theme.bgSurfaceSubtle
                border.width: 0

                ColumnLayout {
                    id: tokCol
                    anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                    spacing: 6
                    MText {
                        Layout.fillWidth: true
                        text: "服务地址：" + AiMcpController.mcpEndpoint
                        fontFamily: Theme.fontMono
                        fontSize: Theme.fontSizeXs
                        color: Theme.textEmphasis
                        elideRight: true
                    }
                    MText {
                        Layout.fillWidth: true
                        text: "桥接程序：" + AiMcpController.mcpBridgePath
                        fontFamily: Theme.fontMono
                        fontSize: Theme.fontSizeXs
                        color: Theme.textMuted
                        elideRight: true
                    }
                }
            }
        ]
    }

    // 分组：权限与安全审核
    MText {
        Layout.leftMargin: 4
        Layout.topMargin: 18
        Layout.bottomMargin: 2
        text: "权限与安全审核"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    // 3. 分级权限开关
    MSettingsRow {
        title: "允许的操作"
        description: "只读库不可写入；默认禁止删除原文件"

        footer: [
            GridLayout {
                Layout.fillWidth: true
                columns: 2
                columnSpacing: 28
                rowSpacing: 12

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    MText { Layout.fillWidth: true; text: "查询与看图"; color: Theme.textBody; fontSize: Theme.fontSizeXs }
                    MToggleSwitch {
                        compact: true
                        checked: mcpTab.permBool("read", true)
                        onToggled: (next) => mcpTab.togglePerm("read", next)
                    }
                }
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    MText { Layout.fillWidth: true; text: "整理标签与文件夹"; color: Theme.textBody; fontSize: Theme.fontSizeXs }
                    MToggleSwitch {
                        compact: true
                        checked: mcpTab.permBool("organize", true)
                        onToggled: (next) => mcpTab.togglePerm("organize", next)
                    }
                }
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    MText { Layout.fillWidth: true; text: "编辑白板"; color: Theme.textBody; fontSize: Theme.fontSizeXs }
                    MToggleSwitch {
                        compact: true
                        checked: mcpTab.permBool("board", true)
                        onToggled: (next) => mcpTab.togglePerm("board", next)
                    }
                }
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    MText { Layout.fillWidth: true; text: "生图与导出（需确认）"; color: Theme.textBody; fontSize: Theme.fontSizeXs }
                    MToggleSwitch {
                        compact: true
                        checked: mcpTab.permBool("generateExport", false)
                        onToggled: (next) => mcpTab.togglePerm("generateExport", next)
                    }
                }
            }
        ]
    }

    // 3b. AI 修改确认方式与整理工具入口
    MSettingsRow {
        showDivider: false
        title: "AI 修改确认方式"
        description: AiMcpController.mcpApprovalMode === "trust"
            ? "自动保存：小批量修改直接生效，随时可在下方撤销"
            : "先预览再保存（推荐）：外部 AI 修改标签或目录前，先弹窗确认"

        MOptionChipsRow {
            model: [
                { id: "strict_diff", label: "先预览再保存" },
                { id: "trust", label: "自动保存" }
            ]
            currentValue: AiMcpController.mcpApprovalMode
            onSelected: (v) => AiMcpController.setMcpApprovalMode(String(v))
        }

        footer: [
            Flow {
                Layout.fillWidth: true
                spacing: 6

                MButton {
                    text: "待确认修改" + (AiMcpController.pendingProposalCount > 0 ? (" (" + AiMcpController.pendingProposalCount + ")") : "")
                    compact: true
                    pill: true
                    variant: AiMcpController.pendingProposalCount > 0 ? "primary" : "default"
                    enabled: LibraryController.libraryOpen
                    onClicked: AiMcpController.openDiffPreview("")
                }
                MButton {
                    text: "AI 建议标签" + (AiMcpController.suggestedTagCount > 0 ? (" (" + AiMcpController.suggestedTagCount + ")") : "")
                    compact: true
                    pill: true
                    variant: AiMcpController.suggestedTagCount > 0 ? "primary" : "default"
                    enabled: LibraryController.libraryOpen
                    onClicked: AiMcpController.setSuggestedTagsModalOpen(true)
                }
                MButton {
                    text: "相似图筛选"
                    compact: true
                    pill: true
                    enabled: LibraryController.libraryOpen
                    onClicked: AiMcpController.setCullingModalOpen(true)
                }
                MButton {
                    text: "参考图打包"
                    compact: true
                    pill: true
                    enabled: LibraryController.libraryOpen
                    onClicked: AiMcpController.openReferencePackModal("")
                }
                MButton {
                    text: "监控自动导入"
                    compact: true
                    pill: true
                    enabled: LibraryController.libraryOpen
                    onClicked: AiMcpController.setWatchInboxModalOpen(true)
                }
            }
        ]
    }

    // 分组：采集与外部扩展
    MText {
        Layout.leftMargin: 4
        Layout.topMargin: 18
        Layout.bottomMargin: 2
        text: "采集与外部扩展"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    // 3c. 浏览器采集插件配对
    MSettingsRow {
        title: "浏览器采集插件"
        description: "配合 Chrome / Edge / Firefox 插件，支持拖动采集、高清截图、画板与批量采集"

        RowLayout {
            spacing: 6
            MButton {
                text: "复制配对码"
                variant: "primary"
                compact: true
                onClicked: AiMcpController.copyIngestPairingCode()
            }
            MButton {
                text: "复制地址"
                compact: true
                onClicked: AiMcpController.copyIngestEndpoint()
            }
            MButton {
                text: "复制密钥"
                compact: true
                onClicked: AiMcpController.copyIngestToken()
            }
            MButton {
                text: "重置密钥"
                variant: "ghost"
                compact: true
                onClicked: AiMcpController.rotateIngestToken()
            }
        }

        footer: [
            Rectangle {
                Layout.fillWidth: true
                implicitHeight: ingCol.implicitHeight + 24
                radius: Theme.radiusXs
                color: Theme.bgSurfaceSubtle
                border.width: 0

                ColumnLayout {
                    id: ingCol
                    anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                    spacing: 6
                    MText {
                        Layout.fillWidth: true
                        text: "采集地址：" + AiMcpController.ingestEndpointBase + "/ingest/web-capture"
                        fontFamily: Theme.fontMono
                        fontSize: Theme.fontSizeXs
                        color: Theme.textEmphasis
                        elideRight: true
                    }
                    MText {
                        Layout.fillWidth: true
                        text: "采集密钥：" + (AiMcpController.ingestToken.length > 14
                            ? (AiMcpController.ingestToken.slice(0, 12) + "••••••••" + AiMcpController.ingestToken.slice(-4))
                            : "尚未生成")
                        fontFamily: Theme.fontMono
                        fontSize: Theme.fontSizeXs
                        color: Theme.textMuted
                        elideRight: true
                    }
                }
            }
        ]
    }

    // 4. AI / MCP 批次操作历史与一键撤销
    MSettingsRow {
        title: "AI 操作记录"
        description: "AI 对素材库的修改均可在此撤销"

        MButton {
            text: "刷新"
            variant: "ghost"
            compact: true
            onClicked: AiMcpController.refreshBatches()
        }

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 6

                MText {
                    visible: AiMcpController.actionBatches.length === 0
                    text: LibraryController.libraryOpen ? "暂无 AI 操作记录" : "请先打开素材库"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }

                Repeater {
                    model: AiMcpController.actionBatches
                    delegate: Rectangle {
                        id: batchRow
                        required property var modelData
                        readonly property bool isUndone: String(batchRow.modelData.status) === "undone"
                        Layout.fillWidth: true
                        implicitHeight: 48
                        radius: Theme.radiusSm
                        color: batchHover.hovered ? Theme.bgHover : "transparent"
                        border.width: 0

                        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                        HoverHandler { id: batchHover }

                        RowLayout {
                            anchors { fill: parent; leftMargin: 10; rightMargin: 8 }
                            spacing: 8

                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 4
                                MText {
                                    Layout.fillWidth: true
                                    text: String(batchRow.modelData.summary || "未命名批次")
                                    color: batchRow.isUndone ? Theme.textMuted : Theme.textEmphasis
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightEmphasis
                                    elideRight: true
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: String(batchRow.modelData.clientName || batchRow.modelData.source)
                                        + " · 影响 " + Number(batchRow.modelData.affectedCount || 0) + " 项"
                                        + (batchRow.isUndone ? " · 已撤销" : "")
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }
                            }

                            MButton {
                                text: batchRow.isUndone ? "已撤销" : "撤销"
                                compact: true
                                enabled: !batchRow.isUndone && !LibraryController.readOnly
                                onClicked: AiMcpController.undoBatch(String(batchRow.modelData.id))
                            }
                        }
                    }
                }
            }
        ]
    }

    // 5. M3 外部 MCP Client 管理（挂载第三方 MCP Server 至内置 AI 对话侧边栏）
    MSettingsRow {
        showDivider: false
        title: "连接外部 MCP 工具"
        description: "连接 Figma、Notion 等外部工具，在 AI 侧边栏直接调用"

        MButton {
            text: extMcpAddBox.visible ? "收起" : "+ 添加工具"
            variant: "ghost"
            compact: true
            onClicked: extMcpAddBox.visible = !extMcpAddBox.visible
        }

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 6

                ColumnLayout {
                    id: extMcpAddBox
                    visible: false
                    Layout.fillWidth: true
                    spacing: 6

                    property string extTransport: "http"

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 6
                        MTextField {
                            id: extNameInput
                            Layout.fillWidth: true
                            placeholder: "名称（如：Figma / Notion）"
                        }
                        MOptionChipsRow {
                            model: [
                                { id: "http", label: "HTTP" },
                                { id: "stdio", label: "Stdio" }
                            ]
                            currentValue: extMcpAddBox.extTransport
                            onSelected: (v) => { extMcpAddBox.extTransport = String(v) }
                        }
                    }
                    MTextField {
                        id: extEndpointInput
                        visible: extMcpAddBox.extTransport === "http"
                        Layout.fillWidth: true
                        placeholder: "服务地址（如：http://127.0.0.1:3845/mcp）"
                    }
                    MTextField {
                        id: extTokenInput
                        visible: extMcpAddBox.extTransport === "http"
                        Layout.fillWidth: true
                        secret: true
                        placeholder: "访问令牌（可选）"
                    }
                    RowLayout {
                        visible: extMcpAddBox.extTransport === "stdio"
                        Layout.fillWidth: true
                        spacing: 6
                        MTextField {
                            id: extCmdInput
                            Layout.preferredWidth: 140
                            placeholder: "命令（如 npx）"
                        }
                        MTextField {
                            id: extArgsInput
                            Layout.fillWidth: true
                            placeholder: "参数（空格分隔）"
                        }
                    }
                    RowLayout {
                        Layout.fillWidth: true
                        Item { Layout.fillWidth: true }
                        MButton {
                            text: "保存"
                            variant: "primary"
                            compact: true
                            onClicked: {
                                AiMcpController.saveExternalMcpServer(
                                    "", extNameInput.text, extMcpAddBox.extTransport,
                                    extEndpointInput.text, extCmdInput.text, extArgsInput.text,
                                    true, extTokenInput.text
                                )
                                extNameInput.text = ""
                                extEndpointInput.text = ""
                                extTokenInput.text = ""
                                extCmdInput.text = ""
                                extArgsInput.text = ""
                                extMcpAddBox.visible = false
                            }
                        }
                    }
                }

                MText {
                    visible: AiMcpController.externalMcpServers.length === 0
                    text: "暂未添加外部工具"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }

                Repeater {
                    model: AiMcpController.externalMcpServers
                    delegate: Rectangle {
                        id: extSrvRow
                        required property var modelData
                        Layout.fillWidth: true
                        implicitHeight: 48
                        radius: Theme.radiusSm
                        color: extSrvHover.hovered ? Theme.bgHover : "transparent"
                        border.width: 0

                        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                        HoverHandler { id: extSrvHover }

                        RowLayout {
                            anchors { fill: parent; leftMargin: 10; rightMargin: 8 }
                            spacing: 8
                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 4
                                MText {
                                    Layout.fillWidth: true
                                    text: String(extSrvRow.modelData.name) + " (" + String(extSrvRow.modelData.transport).toUpperCase() + ")"
                                    color: Theme.textEmphasis
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightEmphasis
                                    elideRight: true
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: String(extSrvRow.modelData.transport) === "stdio"
                                        ? String(extSrvRow.modelData.command)
                                        : String(extSrvRow.modelData.endpoint)
                                    color: Theme.textMuted
                                    fontFamily: Theme.fontMono
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }
                            }
                            MButton {
                                text: "测试"
                                variant: "ghost"
                                compact: true
                                onClicked: AiMcpController.testExternalMcpServer(String(extSrvRow.modelData.id))
                            }
                            MButton {
                                text: "移除"
                                compact: true
                                variant: "danger"
                                onClicked: AiMcpController.deleteExternalMcpServer(String(extSrvRow.modelData.id))
                            }
                        }
                    }
                }
            }
        ]
    }
}
