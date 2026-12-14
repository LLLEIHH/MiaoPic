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
    }

    // 1. 本地 Streamable HTTP MCP Server 启停与状态
    MSettingsRow {
        title: "MiaoPic 本地 MCP Server（Streamable HTTP + Stdio 代理）"
        description: AiMcpController.mcpRunning
            ? ("运行中 · " + AiMcpController.mcpEndpoint + "（支持 Cursor / Antigravity / Claude 实时读写与白板联动）")
            : "已停止 · 启动后仅监听 127.0.0.1 并校验 Bearer Token 与 Origin 防护"

        RowLayout {
            spacing: 6
            MButton {
                text: AiMcpController.mcpRunning ? "停止服务" : "启动 MCP 服务"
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
        title: "外部 AI 客户端一键接入"
        description: "HTTP 模式享受桌面选区实时感知与 Qt 画面即时刷新；Stdio 桥接器在桌面端关闭时自动回退直连 SQLite WAL"

        RowLayout {
            spacing: 6
            MButton {
                text: "复制 HTTP 配置"
                variant: "primary"
                compact: true
                onClicked: AiMcpController.copyHttpMcpConfig()
            }
            MButton {
                text: "复制 Stdio 桥接配置"
                compact: true
                onClicked: AiMcpController.copyStdioMcpConfig()
            }
            MButton {
                text: "轮换令牌"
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
        title: "MCP 分级权限护栏"
        description: "只读素材库会自动硬拦截一切写操作；物理删除与移入回收站默认永久禁用"

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 6

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    MButton {
                        text: (mcpTab.permBool("read", true) ? "✓ " : "✕ ") + "1. 只读查询与看图"
                        compact: true
                        variant: "default"
                        active: mcpTab.permBool("read", true)
                        onClicked: mcpTab.togglePerm("read", !mcpTab.permBool("read", true))
                    }
                    MButton {
                        text: (mcpTab.permBool("organize", true) ? "✓ " : "✕ ") + "2. 标签/目录/批注写入"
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
                        text: (mcpTab.permBool("board", true) ? "✓ " : "✕ ") + "3. Moodboard 白板编排"
                        compact: true
                        variant: "default"
                        active: mcpTab.permBool("board", true)
                        onClicked: mcpTab.togglePerm("board", !mcpTab.permBool("board", true))
                    }
                    MButton {
                        text: (mcpTab.permBool("generateExport", false) ? "✓ " : "✕ ") + "4. 生图与磁盘导出（需弹窗确认）"
                        compact: true
                        variant: "default"
                        active: mcpTab.permBool("generateExport", false)
                        onClicked: mcpTab.togglePerm("generateExport", !mcpTab.permBool("generateExport", false))
                    }
                }
            }
        ]
    }

    // 4. AI / MCP 批次操作历史与一键撤销
    MSettingsRow {
        title: "AI / MCP 最近写入批次（一键事务撤销）"
        description: "所有外部 Agent 与内置 AI 写库操作均自动留存变更前快照，可随时一键回滚"

        MButton {
            text: "刷新记录"
            compact: true
            onClicked: AiMcpController.refreshBatches()
        }

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 6

                MText {
                    visible: AiMcpController.actionBatches.length === 0
                    text: LibraryController.libraryOpen ? "当前素材库暂无 AI / MCP 写入记录" : "请先打开素材库以查看操作审计历史"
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
        title: "外部 MCP Client（挂载至内置 AI 对话侧边栏）"
        description: "连接 Figma / Blender / Notion / Obsidian 等外部 MCP Server，内置 AI 侧边栏将自动合并其工具跨软件协作"

        MButton {
            text: extMcpAddBox.visible ? "收起" : "+ 添加外部 MCP"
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
                            placeholder: "名称（如：Figma MCP / Notion MCP）"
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
                        placeholder: "HTTP 端点 URL（如：http://127.0.0.1:3845/mcp）"
                    }
                    MTextField {
                        id: extTokenInput
                        visible: extMcpAddBox.extTransport === "http"
                        Layout.fillWidth: true
                        secret: true
                        placeholder: "可选 Bearer Token（DPAPI 加密保存）"
                    }
                    RowLayout {
                        visible: extMcpAddBox.extTransport === "stdio"
                        Layout.fillWidth: true
                        spacing: 6
                        MTextField {
                            id: extCmdInput
                            Layout.preferredWidth: 140
                            placeholder: "可执行命令（如 npx）"
                        }
                        MTextField {
                            id: extArgsInput
                            Layout.fillWidth: true
                            placeholder: "参数列表（空格分隔）"
                        }
                    }
                    RowLayout {
                        Layout.fillWidth: true
                        Item { Layout.fillWidth: true }
                        MButton {
                            text: "保存并挂载"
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
                    text: "暂未挂载外部 MCP Server"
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
                                text: "测试工具"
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
