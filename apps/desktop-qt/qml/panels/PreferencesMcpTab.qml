// PreferencesMcpTab.qml — 偏好设置：混合形态 MCP Server 控制台、分级权限、一键客户端配置与操作撤销
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: mcpTab
    spacing: 10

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

    // 1. 本地 Streamable HTTP MCP Server 启停与状态
    MSettingsRow {
        title: "本地 MCP 服务"
        description: AiMcpController.mcpRunning
            ? ("运行中 · " + AiMcpController.mcpEndpoint + "（可供外部 AI 工具连接）")
            : "已停止 · 仅本机可访问"

        RowLayout {
            spacing: 6
            MButton {
                text: AiMcpController.mcpRunning ? "停止服务" : "启动服务"
                variant: AiMcpController.mcpRunning ? "danger" : "primary"
                compact: true
                onClicked: {
                    if (AiMcpController.mcpRunning) AiMcpController.stopMcpServer()
                    else AiMcpController.startMcpServer()
                }
            }
            MButton {
                text: AiMcpController.mcpAutoStart ? "自启：开" : "自启：关"
                compact: true
                onClicked: AiMcpController.updateMcpSettings(
                    AiMcpController.mcpPort,
                    !AiMcpController.mcpAutoStart,
                    AiMcpController.mcpPermissions
                )
            }
        }
    }

    // 2. 客户端一键接入配置（Streamable HTTP / Stdio 桥接器）
    MSettingsRow {
        title: "连接外部 AI 工具"
        description: "复制配置到 Cursor、Claude 等工具即可连接本素材库"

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
                text: "重置令牌"
                compact: true
                onClicked: AiMcpController.rotateMcpToken()
            }
        }

        footer: [
            Rectangle {
                Layout.fillWidth: true
                implicitHeight: tokCol.implicitHeight + 14
                radius: Theme.radiusXs
                color: Theme.isDark ? "#18FFFFFF" : "#100F172A"
                border.width: 1
                border.color: Theme.isDark ? "#22FFFFFF" : "#1D0F172A"

                ColumnLayout {
                    id: tokCol
                    anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 10; rightMargin: 10 }
                    spacing: 3
                    MText {
                        Layout.fillWidth: true
                        text: "Endpoint: " + AiMcpController.mcpEndpoint
                        fontFamily: Theme.fontMono
                        fontSize: Theme.fontSizeXs
                        color: Theme.textEmphasis
                        elideRight: true
                    }
                    MText {
                        Layout.fillWidth: true
                        text: "Stdio Bridge: " + AiMcpController.mcpBridgePath
                        fontFamily: Theme.fontMono
                        fontSize: Theme.fontSizeXs
                        color: Theme.textMuted
                        elideRight: true
                    }
                }
            }
        ]
    }

    // 3. 4 档分级权限开关（默认不开放物理删除与回收站）
    MSettingsRow {
        title: "权限控制"
        description: "只读库禁止写入；默认不允许删除文件"

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 6

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    MButton {
                        text: (mcpTab.permBool("read", true) ? "✓ " : "✕ ") + "1. 查询与看图"
                        compact: true
                        variant: "default"
                        active: mcpTab.permBool("read", true)
                        onClicked: mcpTab.togglePerm("read", !mcpTab.permBool("read", true))
                    }
                    MButton {
                        text: (mcpTab.permBool("organize", true) ? "✓ " : "✕ ") + "2. 编辑标签与目录"
                        compact: true
                        variant: "default"
                        active: mcpTab.permBool("organize", true)
                        onClicked: mcpTab.togglePerm("organize", !mcpTab.permBool("organize", true))
                    }
                }
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    MButton {
                        text: (mcpTab.permBool("board", true) ? "✓ " : "✕ ") + "3. 编辑白板"
                        compact: true
                        variant: "default"
                        active: mcpTab.permBool("board", true)
                        onClicked: mcpTab.togglePerm("board", !mcpTab.permBool("board", true))
                    }
                    MButton {
                        text: (mcpTab.permBool("generateExport", false) ? "✓ " : "✕ ") + "4. 生图与导出（需确认）"
                        compact: true
                        variant: "default"
                        active: mcpTab.permBool("generateExport", false)
                        onClicked: mcpTab.togglePerm("generateExport", !mcpTab.permBool("generateExport", false))
                    }
                }
            }
        ]
    }

    // 3b. E3 审批策略与受控治理工作台（严格先审后改 vs 高效信任模式 + 建议标签池 + 废片选优）
    MSettingsRow {
        title: "MCP 写入审批策略"
        description: AiMcpController.mcpApprovalMode === "trust"
            ? "高效信任模式：小批量直写并记录审计批次（可一键撤销），大批量仍弹确认"
            : "严格先审后改（推荐）：外部 MCP 修改元数据/目录一律生成 Diff 提案，在桌面端逐项勾选确认后落盘"

        MOptionChipsRow {
            model: [
                { id: "strict_diff", label: "严格先审后改" },
                { id: "trust", label: "高效信任模式" }
            ]
            currentValue: AiMcpController.mcpApprovalMode
            onSelected: (v) => AiMcpController.setMcpApprovalMode(String(v))
        }

        footer: [
            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                MButton {
                    text: "待审 Diff 提案" + (AiMcpController.pendingProposalCount > 0 ? (" (" + AiMcpController.pendingProposalCount + ")") : "")
                    compact: true
                    variant: AiMcpController.pendingProposalCount > 0 ? "primary" : "default"
                    enabled: LibraryController.libraryOpen
                    onClicked: AiMcpController.openDiffPreview("")
                }
                MButton {
                    text: "建议新标签池" + (AiMcpController.suggestedTagCount > 0 ? (" (" + AiMcpController.suggestedTagCount + ")") : "")
                    compact: true
                    variant: AiMcpController.suggestedTagCount > 0 ? "primary" : "default"
                    enabled: LibraryController.libraryOpen
                    onClicked: AiMcpController.setSuggestedTagsModalOpen(true)
                }
                MButton {
                    text: "近似废片选优"
                    compact: true
                    enabled: LibraryController.libraryOpen
                    onClicked: AiMcpController.setCullingModalOpen(true)
                }
                MButton {
                    text: "多模态参考包"
                    compact: true
                    enabled: LibraryController.libraryOpen
                    onClicked: AiMcpController.openReferencePackModal("")
                }
                MButton {
                    text: "Watch Inbox"
                    compact: true
                    enabled: LibraryController.libraryOpen
                    onClicked: AiMcpController.setWatchInboxModalOpen(true)
                }
            }
        ]
    }

    // 3c. E4 浏览器扩展采集配对（独立低权 Ingest Token，与 MCP 高权令牌严格隔离）
    MSettingsRow {
        title: "浏览器灵感捕获（Chrome / Edge MV3）"
        description: "使用独立采集令牌将 Midjourney / 即梦 / 可灵及网页参考图一键存入本库（目录：v3/extensions/browser-capture）"

        RowLayout {
            spacing: 6
            MButton {
                text: "复制采集地址"
                compact: true
                onClicked: AiMcpController.copyIngestEndpoint()
            }
            MButton {
                text: "复制采集令牌"
                variant: "primary"
                compact: true
                onClicked: AiMcpController.copyIngestToken()
            }
            MButton {
                text: "重置采集令牌"
                compact: true
                onClicked: AiMcpController.rotateIngestToken()
            }
        }

        footer: [
            Rectangle {
                Layout.fillWidth: true
                implicitHeight: ingCol.implicitHeight + 12
                radius: Theme.radiusXs
                color: Theme.isDark ? "#18FFFFFF" : "#100F172A"
                border.width: 1
                border.color: Theme.isDark ? "#22FFFFFF" : "#1D0F172A"

                ColumnLayout {
                    id: ingCol
                    anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 10; rightMargin: 10 }
                    spacing: 2
                    MText {
                        Layout.fillWidth: true
                        text: "Capture API: " + AiMcpController.ingestEndpointBase + "/ingest/web-capture"
                        fontFamily: Theme.fontMono
                        fontSize: Theme.fontSizeXs
                        color: Theme.textEmphasis
                        elideRight: true
                    }
                    MText {
                        Layout.fillWidth: true
                        text: "Ingest Token: " + (AiMcpController.ingestToken.length > 14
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
                        implicitHeight: 38
                        radius: Theme.radiusXs
                        color: "transparent"
                        border.width: 1
                        border.color: Theme.isDark ? "#22FFFFFF" : "#1D0F172A"

                        RowLayout {
                            anchors { fill: parent; leftMargin: 10; rightMargin: 8 }
                            spacing: 8

                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 1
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
        title: "连接外部 MCP 工具"
        description: "连接 Figma、Notion 等外部工具，在 AI 侧边栏直接调用"

        MButton {
            text: extMcpAddBox.visible ? "收起" : "+ 添加工具"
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
                        implicitHeight: 38
                        radius: Theme.radiusXs
                        color: "transparent"
                        border.width: 1
                        border.color: Theme.isDark ? "#22FFFFFF" : "#1D0F172A"

                        RowLayout {
                            anchors { fill: parent; leftMargin: 10; rightMargin: 8 }
                            spacing: 6
                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 1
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
                                    fontSize: 10
                                    elideRight: true
                                }
                            }
                            MButton {
                                text: "测试"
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
