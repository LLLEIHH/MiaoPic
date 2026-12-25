// PreferencesMcpTab.qml — 偏好设置：MCP 服务中心（本机服务与接入 / 权限与操作记录 / 外部 MCP 扩展）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: mcpTab
    spacing: 0

    // 二级分区：server（本机服务与接入）| security（权限与操作记录）| external（外部 MCP 扩展）
    property string activeSection: "server"
    property bool showMcpDetails: false
    property bool showIngestManual: false
    property bool showExternalAddForm: false

    readonly property var permissionRows: [
        {
            key: "read",
            fallback: true,
            title: "查询与看图",
            desc: "允许搜索素材、查看标签与目录结构，以及读取图片内容"
        },
        {
            key: "organize",
            fallback: true,
            title: "整理标签与文件夹",
            desc: "允许新增或修改标签、评分、移动素材归属与新建文件夹"
        },
        {
            key: "board",
            fallback: true,
            title: "编辑白板",
            desc: "允许在灵感白板中添加、排列、分组或更新参考图节点"
        },
        {
            key: "generateExport",
            fallback: false,
            title: "生图与导出（高敏）",
            desc: "允许触发 ComfyUI / 云端生图或导出文件，执行前强制二次确认"
        }
    ]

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
    }

    // ═══════════════════════ 顶部二级分区导航 ═══════════════════════
    RowLayout {
        Layout.fillWidth: true
        Layout.topMargin: 4
        Layout.bottomMargin: 12
        spacing: 10

        MOptionChipsRow {
            model: [
                { id: "server", label: "本机服务与接入" },
                {
                    id: "security",
                    label: AiMcpController.pendingProposalCount > 0
                        ? ("权限与操作记录 (" + AiMcpController.pendingProposalCount + ")")
                        : "权限与操作记录"
                },
                {
                    id: "external",
                    label: AiMcpController.externalMcpServers.length > 0
                        ? ("外部 MCP 扩展 (" + AiMcpController.externalMcpServers.length + ")")
                        : "外部 MCP 扩展"
                }
            ]
            currentValue: mcpTab.activeSection
            onSelected: (v) => { mcpTab.activeSection = String(v) }
        }

        Item { Layout.fillWidth: true }
    }

    // ═══════════════════════ 分区 1：本机服务与接入（外部工具连入 MiaoPic） ═══════════════════════
    ColumnLayout {
        visible: mcpTab.activeSection === "server"
        Layout.fillWidth: true
        spacing: 0

        Rectangle {
            Layout.fillWidth: true
            Layout.bottomMargin: 6
            implicitHeight: srvGuideLbl.implicitHeight + 20
            radius: Theme.radiusSm
            color: Theme.bgSurfaceSubtle

            MText {
                id: srvGuideLbl
                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                text: "将 MiaoPic 作为本机服务开放给外部 AI 工具（如 Cursor、Claude Desktop）与浏览器采集插件。仅监听本机 127.0.0.1，不对外网暴露。"
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }

        // 1. 本机服务总开关
        MSettingsRow {
            title: "本机 MCP 与采集服务"
            description: AiMcpController.mcpRunning
                ? ("运行中 · 端口 " + AiMcpController.mcpPort + "（同时供外部 AI 工具与浏览器采集插件连接）")
                : "已停止 · 开启后外部 AI（HTTP 模式）与浏览器采集插件方可连接"

            RowLayout {
                spacing: 8
                MPill {
                    label: AiMcpController.mcpRunning ? "运行中" : "已停止"
                    dotColor: AiMcpController.mcpRunning ? Theme.statusOk : Theme.textMuted
                    active: AiMcpController.mcpRunning
                }
                MToggleSwitch {
                    checked: AiMcpController.mcpRunning
                    onToggled: (next) => {
                        if (next) AiMcpController.startMcpServer()
                        else AiMcpController.stopMcpServer()
                    }
                }
            }

            footer: [
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: autoStartRow.implicitHeight + 16
                    radius: Theme.radiusSm
                    color: Theme.bgSurfaceSubtle

                    RowLayout {
                        id: autoStartRow
                        anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                        spacing: 8
                        MText {
                            Layout.fillWidth: true
                            text: "启动 MiaoPic 时自动开启本机服务"
                            color: Theme.textBody
                            fontSize: Theme.fontSizeXs
                        }
                        MToggleSwitch {
                            compact: true
                            checked: AiMcpController.mcpAutoStart
                            onToggled: (next) => AiMcpController.updateMcpSettings(
                                AiMcpController.mcpPort,
                                next,
                                AiMcpController.mcpPermissions
                            )
                        }
                    }
                }
            ]
        }

        // 2. 外部 AI 客户端一键接入（双卡对比 HTTP vs Stdio）
        MSettingsRow {
            title: "接入外部 AI 工具（让外部 AI 读写本库）"
            description: "根据你使用的 AI 客户端支持的协议，复制对应 JSON 粘贴至其 MCP 配置文件即可"

            footer: [
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 10

                        // HTTP 模式卡片
                        Rectangle {
                            Layout.fillWidth: true
                            Layout.preferredWidth: 1
                            Layout.fillHeight: true
                            implicitHeight: httpCardCol.implicitHeight + 24
                            radius: Theme.radiusCard
                            color: Theme.bgSurfaceSubtle
                            border.width: 1
                            border.color: Theme.borderSubtle

                            ColumnLayout {
                                id: httpCardCol
                                anchors.fill: parent
                                anchors.margins: 12
                                spacing: 7

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: 6
                                    MText {
                                        text: "HTTP 模式"
                                        color: Theme.textPrimary
                                        fontSize: Theme.fontSizeXs
                                        fontWeight: Theme.weightEmphasis
                                    }
                                    MPill { label: "推荐"; active: true }
                                    Item { Layout.fillWidth: true }
                                }

                                MText {
                                    Layout.fillWidth: true
                                    text: "适合 Cursor、Windsurf、Antigravity 等支持 Streamable HTTP 的工具，可实时联动当前选中项与白板（需开启上方本机服务）。"
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }

                                Item { Layout.fillHeight: true }

                                MButton {
                                    Layout.topMargin: 2
                                    text: "复制 HTTP 配置"
                                    variant: "primary"
                                    compact: true
                                    onClicked: AiMcpController.copyHttpMcpConfig()
                                }
                            }
                        }

                        // Stdio 模式卡片
                        Rectangle {
                            Layout.fillWidth: true
                            Layout.preferredWidth: 1
                            Layout.fillHeight: true
                            implicitHeight: stdioCardCol.implicitHeight + 24
                            radius: Theme.radiusCard
                            color: Theme.bgSurfaceSubtle
                            border.width: 1
                            border.color: Theme.borderSubtle

                            ColumnLayout {
                                id: stdioCardCol
                                anchors.fill: parent
                                anchors.margins: 12
                                spacing: 7

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: 6
                                    MText {
                                        text: "Stdio 桥接模式"
                                        color: Theme.textPrimary
                                        fontSize: Theme.fontSizeXs
                                        fontWeight: Theme.weightEmphasis
                                    }
                                    MPill { label: "按需拉起"; active: false }
                                    Item { Layout.fillWidth: true }
                                }

                                MText {
                                    Layout.fillWidth: true
                                    text: "适合 Claude Desktop 等仅支持本地命令行的客户端，由客户端自动启动本机桥接程序读写当前素材库。"
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }

                                Item { Layout.fillHeight: true }

                                MButton {
                                    Layout.topMargin: 2
                                    text: "复制 Stdio 配置"
                                    variant: "default"
                                    compact: true
                                    onClicked: AiMcpController.copyStdioMcpConfig()
                                }
                            }
                        }
                    }

                    // 连接地址、桥接程序路径与密钥重置（默认收起）
                    Rectangle {
                        Layout.fillWidth: true
                        implicitHeight: mcpDetailWrap.implicitHeight + 18
                        radius: Theme.radiusSm
                        color: Theme.bgSurfaceSubtle

                        ColumnLayout {
                            id: mcpDetailWrap
                            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 9 }
                            spacing: 6

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                MText {
                                    Layout.fillWidth: true
                                    text: "HTTP 端点：" + AiMcpController.mcpEndpoint
                                    fontFamily: Theme.fontMono
                                    fontSize: Theme.fontSizeXs
                                    color: Theme.textSecondary
                                    elideRight: true
                                }
                                MButton {
                                    text: mcpTab.showMcpDetails ? "收起详情" : "路径与密钥"
                                    variant: "ghost"
                                    compact: true
                                    onClicked: mcpTab.showMcpDetails = !mcpTab.showMcpDetails
                                }
                            }

                            ColumnLayout {
                                visible: mcpTab.showMcpDetails
                                Layout.fillWidth: true
                                spacing: 6

                                MText {
                                    Layout.fillWidth: true
                                    text: "桥接程序：" + AiMcpController.mcpBridgePath
                                    fontFamily: Theme.fontMono
                                    fontSize: Theme.fontSizeXs
                                    color: Theme.textMuted
                                    elideRight: true
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: 8
                                    MText {
                                        Layout.fillWidth: true
                                        text: "若怀疑访问令牌泄露，可重置 MCP 密钥（重置后需重新复制配置到外部客户端）"
                                        color: Theme.textMuted
                                        fontSize: Theme.fontSizeXs
                                        wrap: true
                                    }
                                    MButton {
                                        text: "重置 MCP 密钥"
                                        variant: "danger"
                                        compact: true
                                        onClicked: AiMcpController.rotateMcpToken()
                                    }
                                }
                            }
                        }
                    }
                }
            ]
        }

        // 3. 浏览器采集插件配对
        MSettingsRow {
            showDivider: false
            title: "浏览器采集插件"
            description: "配合 Chrome / Edge / Firefox 插件，支持网页拖拽采集、高清截图与批量入库（使用独立采集密钥，与 MCP 权限隔离）"

            RowLayout {
                spacing: 6
                MButton {
                    text: "复制配对码"
                    variant: "primary"
                    compact: true
                    onClicked: AiMcpController.copyIngestPairingCode()
                }
                MButton {
                    text: mcpTab.showIngestManual ? "收起" : "手动配置"
                    variant: "ghost"
                    compact: true
                    onClicked: mcpTab.showIngestManual = !mcpTab.showIngestManual
                }
            }

            footer: [
                ColumnLayout {
                    visible: !AiMcpController.mcpRunning || mcpTab.showIngestManual
                    Layout.fillWidth: true
                    spacing: 8

                    MText {
                        visible: !AiMcpController.mcpRunning
                        Layout.fillWidth: true
                        text: "提示：当前「本机 MCP 与采集服务」未开启，请先在上方打开后再连接浏览器采集插件。"
                        color: Theme.statusBusy
                        fontSize: Theme.fontSizeXs
                        wrap: true
                    }

                    Rectangle {
                        visible: mcpTab.showIngestManual
                        Layout.fillWidth: true
                        implicitHeight: ingCol.implicitHeight + 22
                        radius: Theme.radiusSm
                        color: Theme.bgSurfaceSubtle

                        ColumnLayout {
                            id: ingCol
                            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 11 }
                            spacing: 8

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                MText {
                                    Layout.fillWidth: true
                                    text: "采集地址：" + AiMcpController.ingestEndpointBase + "/ingest/web-capture"
                                    fontFamily: Theme.fontMono
                                    fontSize: Theme.fontSizeXs
                                    color: Theme.textEmphasis
                                    elideRight: true
                                }
                                MButton {
                                    text: "复制地址"
                                    variant: "ghost"
                                    compact: true
                                    onClicked: AiMcpController.copyIngestEndpoint()
                                }
                            }

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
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
                                MButton {
                                    text: "复制密钥"
                                    variant: "ghost"
                                    compact: true
                                    onClicked: AiMcpController.copyIngestToken()
                                }
                                MButton {
                                    text: "重置"
                                    variant: "danger"
                                    compact: true
                                    onClicked: AiMcpController.rotateIngestToken()
                                }
                            }
                        }
                    }
                }
            ]
        }
    }

    // ═══════════════════════ 分区 2：权限与操作记录 ═══════════════════════
    ColumnLayout {
        visible: mcpTab.activeSection === "security"
        Layout.fillWidth: true
        spacing: 0

        Rectangle {
            Layout.fillWidth: true
            Layout.bottomMargin: 6
            implicitHeight: secGuideLbl.implicitHeight + 20
            radius: Theme.radiusSm
            color: Theme.bgSurfaceSubtle

            MText {
                id: secGuideLbl
                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                text: "精细控制外部 AI 通过 MCP 访问素材库时的权限与审核流程。只读素材库自动禁止任何写入，且所有操作默认绝不删除硬盘原文件。"
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }

        // 1. 外部 AI 修改确认方式 + 待审提案快捷入口
        MSettingsRow {
            title: "外部 AI 修改确认方式"
            description: AiMcpController.mcpApprovalMode === "trust"
                ? "自动保存：小批量修改直接写入素材库，随时可在下方「操作历史」一键撤销"
                : "先预览再保存（推荐）：外部 AI 修改标签、评分或目录前先生成变更提案，由你预览确认后再写入"

            MOptionChipsRow {
                model: [
                    { id: "strict_diff", label: "先预览再保存" },
                    { id: "trust", label: "自动保存" }
                ]
                currentValue: AiMcpController.mcpApprovalMode
                onSelected: (v) => AiMcpController.setMcpApprovalMode(String(v))
            }

            footer: [
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: propRow.implicitHeight + 18
                    radius: Theme.radiusSm
                    color: AiMcpController.pendingProposalCount > 0 ? Theme.accentSoft : Theme.bgSurfaceSubtle
                    border.width: AiMcpController.pendingProposalCount > 0 ? 1 : 0
                    border.color: Theme.accentRing

                    RowLayout {
                        id: propRow
                        anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 10 }
                        spacing: 8

                        Rectangle {
                            implicitWidth: 7
                            implicitHeight: 7
                            radius: 4
                            color: AiMcpController.pendingProposalCount > 0 ? Theme.accent : Theme.statusOk
                        }
                        MText {
                            Layout.fillWidth: true
                            text: !LibraryController.libraryOpen
                                ? "打开素材库后可查看外部 AI 的待确认修改提案"
                                : (AiMcpController.pendingProposalCount > 0
                                    ? ("当前有 " + AiMcpController.pendingProposalCount + " 项外部 AI 修改等待你预览确认")
                                    : "当前没有待确认的修改提案")
                            color: AiMcpController.pendingProposalCount > 0 ? Theme.textPrimary : Theme.textSecondary
                            fontSize: Theme.fontSizeXs
                            elideRight: true
                        }
                        MButton {
                            text: AiMcpController.pendingProposalCount > 0
                                ? ("预览确认 (" + AiMcpController.pendingProposalCount + ")")
                                : "查看提案"
                            variant: AiMcpController.pendingProposalCount > 0 ? "primary" : "default"
                            compact: true
                            pill: true
                            enabled: LibraryController.libraryOpen
                            onClicked: AiMcpController.openDiffPreview("")
                        }
                    }
                }
            ]
        }

        // 2. 分级权限开关（每项配清晰说明）
        MSettingsRow {
            title: "MCP 分级权限"
            description: "限制外部 AI 工具可调用的接口范围；关闭后对应工具会立即被拒绝"

            footer: [
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: permsCol.implicitHeight + 12
                    radius: Theme.radiusCard
                    color: Theme.bgSurfaceSubtle
                    border.width: 1
                    border.color: Theme.borderSubtle

                    ColumnLayout {
                        id: permsCol
                        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 6 }
                        spacing: 0

                        Repeater {
                            model: mcpTab.permissionRows
                            delegate: ColumnLayout {
                                id: permItem
                                required property var modelData
                                required property int index
                                readonly property string pKey: String(permItem.modelData.key)
                                readonly property bool pFallback: Boolean(permItem.modelData.fallback)

                                Layout.fillWidth: true
                                spacing: 0

                                Rectangle {
                                    visible: permItem.index > 0
                                    Layout.fillWidth: true
                                    Layout.leftMargin: 10
                                    Layout.rightMargin: 10
                                    implicitHeight: 1
                                    color: Theme.borderSubtle
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    Layout.leftMargin: 10
                                    Layout.rightMargin: 10
                                    Layout.topMargin: 8
                                    Layout.bottomMargin: 8
                                    spacing: 10

                                    ColumnLayout {
                                        Layout.fillWidth: true
                                        Layout.minimumWidth: 0
                                        spacing: 2
                                        MText {
                                            text: String(permItem.modelData.title)
                                            color: Theme.textPrimary
                                            fontSize: Theme.fontSizeXs
                                            fontWeight: Theme.weightEmphasis
                                        }
                                        MText {
                                            Layout.fillWidth: true
                                            text: String(permItem.modelData.desc)
                                            color: Theme.textMuted
                                            fontSize: Theme.fontSizeXs
                                            wrap: true
                                        }
                                    }

                                    MToggleSwitch {
                                        compact: true
                                        checked: mcpTab.permBool(permItem.pKey, permItem.pFallback)
                                        onToggled: (next) => mcpTab.togglePerm(permItem.pKey, next)
                                    }
                                }
                            }
                        }
                    }
                }
            ]
        }

        // 3. AI / MCP 批次操作历史与一键撤销
        MSettingsRow {
            showDivider: false
            title: "操作历史与一键撤销"
            description: "记录内置 AI 与外部 MCP 客户端对当前素材库的批量变更，支持按批次撤销"

            MButton {
                text: "刷新"
                variant: "ghost"
                compact: true
                pill: true
                onClicked: AiMcpController.refreshBatches()
            }

            footer: [
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    Rectangle {
                        visible: AiMcpController.actionBatches.length === 0
                        Layout.fillWidth: true
                        implicitHeight: 40
                        radius: Theme.radiusSm
                        color: Theme.bgSurfaceSubtle

                        MText {
                            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                            text: LibraryController.libraryOpen ? "当前素材库暂无 AI / MCP 操作记录" : "请先打开素材库以查看操作记录"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }
                    }

                    Repeater {
                        model: AiMcpController.actionBatches
                        delegate: Rectangle {
                            id: batchRow
                            required property var modelData
                            readonly property bool isUndone: String(batchRow.modelData.status) === "undone"
                            Layout.fillWidth: true
                            implicitHeight: 50
                            radius: Theme.radiusSm
                            color: batchHover.hovered ? Theme.bgHover : Theme.bgSurfaceSubtle

                            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                            HoverHandler { id: batchHover }

                            RowLayout {
                                anchors { fill: parent; leftMargin: 12; rightMargin: 10 }
                                spacing: 8

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    Layout.minimumWidth: 0
                                    spacing: 3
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
    }

    // ═══════════════════════ 分区 3：外部 MCP 扩展（MiaoPic 连出第三方工具） ═══════════════════════
    ColumnLayout {
        visible: mcpTab.activeSection === "external"
        Layout.fillWidth: true
        spacing: 0

        Rectangle {
            Layout.fillWidth: true
            Layout.bottomMargin: 6
            implicitHeight: extGuideLbl.implicitHeight + 20
            radius: Theme.radiusSm
            color: Theme.bgSurfaceSubtle

            MText {
                id: extGuideLbl
                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                text: "让 MiaoPic 内置 AI 侧边栏主动调用 Figma、Notion 等第三方 MCP 工具。注意：这里与「本机服务与接入」方向相反，是 MiaoPic 作为客户端去连接外部服务。"
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }

        MSettingsRow {
            showDivider: false
            title: "已挂载的第三方 MCP 服务"
            description: "添加并启用后，可在主界面右侧 AI 对话侧边栏中直接调用这些外部工具"

            MButton {
                text: mcpTab.showExternalAddForm ? "收起表单" : "+ 添加外部服务"
                variant: mcpTab.showExternalAddForm ? "ghost" : "primary"
                compact: true
                pill: true
                onClicked: mcpTab.showExternalAddForm = !mcpTab.showExternalAddForm
            }

            footer: [
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    // 新增第三方 MCP 服务表单
                    Rectangle {
                        id: extMcpAddBox
                        visible: mcpTab.showExternalAddForm
                        Layout.fillWidth: true
                        implicitHeight: extFormCol.implicitHeight + 26
                        radius: Theme.radiusCard
                        color: Theme.bgSurfaceSubtle
                        border.width: 1
                        border.color: Theme.borderSubtle

                        property string extTransport: "http"

                        ColumnLayout {
                            id: extFormCol
                            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 13 }
                            spacing: 9

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 8
                                MText { text: "服务名称"; Layout.preferredWidth: 64; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                                MTextField {
                                    id: extNameInput
                                    Layout.fillWidth: true
                                    placeholder: "如：Figma / Notion / 本地文件工具"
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

                            RowLayout {
                                visible: extMcpAddBox.extTransport === "http"
                                Layout.fillWidth: true
                                spacing: 8
                                MText { text: "服务地址"; Layout.preferredWidth: 64; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                                MTextField {
                                    id: extEndpointInput
                                    Layout.fillWidth: true
                                    monospace: true
                                    placeholder: "http://127.0.0.1:3845/mcp"
                                }
                            }

                            RowLayout {
                                visible: extMcpAddBox.extTransport === "http"
                                Layout.fillWidth: true
                                spacing: 8
                                MText { text: "访问令牌"; Layout.preferredWidth: 64; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                                MTextField {
                                    id: extTokenInput
                                    Layout.fillWidth: true
                                    secret: true
                                    placeholder: "可选（Bearer Token，本机加密保存）"
                                }
                            }

                            RowLayout {
                                visible: extMcpAddBox.extTransport === "stdio"
                                Layout.fillWidth: true
                                spacing: 8
                                MText { text: "启动命令"; Layout.preferredWidth: 64; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                                MTextField {
                                    id: extCmdInput
                                    Layout.preferredWidth: 130
                                    monospace: true
                                    placeholder: "如 npx / uvx"
                                }
                                MTextField {
                                    id: extArgsInput
                                    Layout.fillWidth: true
                                    monospace: true
                                    placeholder: "命令行参数（空格分隔）"
                                }
                            }

                            RowLayout {
                                Layout.fillWidth: true
                                Layout.topMargin: 2
                                spacing: 6
                                Item { Layout.fillWidth: true }
                                MButton {
                                    text: "取消"
                                    variant: "ghost"
                                    compact: true
                                    onClicked: mcpTab.showExternalAddForm = false
                                }
                                MButton {
                                    text: "保存并挂载"
                                    variant: "primary"
                                    compact: true
                                    enabled: extNameInput.text.trim().length > 0
                                        && (extMcpAddBox.extTransport === "http"
                                            ? extEndpointInput.text.trim().length > 0
                                            : extCmdInput.text.trim().length > 0)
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
                                        mcpTab.showExternalAddForm = false
                                    }
                                }
                            }
                        }
                    }

                    // 空状态提示（带方向区分引导）
                    Rectangle {
                        visible: AiMcpController.externalMcpServers.length === 0 && !mcpTab.showExternalAddForm
                        Layout.fillWidth: true
                        implicitHeight: emptyExtLbl.implicitHeight + 24
                        radius: Theme.radiusSm
                        color: Theme.bgSurfaceSubtle

                        MText {
                            id: emptyExtLbl
                            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
                            text: "暂未挂载第三方 MCP 服务。如果你只需要让 Cursor、Claude Desktop 等工具读取 MiaoPic 素材库，请切换至「本机服务与接入」标签页。"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }
                    }

                    Repeater {
                        model: AiMcpController.externalMcpServers
                        delegate: Rectangle {
                            id: extSrvRow
                            required property var modelData
                            Layout.fillWidth: true
                            implicitHeight: 54
                            radius: Theme.radiusSm
                            color: extSrvHover.hovered ? Theme.bgHover : Theme.bgSurfaceSubtle

                            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                            HoverHandler { id: extSrvHover }

                            RowLayout {
                                anchors { fill: parent; leftMargin: 12; rightMargin: 10 }
                                spacing: 8

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    Layout.minimumWidth: 0
                                    spacing: 3
                                    RowLayout {
                                        spacing: 6
                                        MText {
                                            text: String(extSrvRow.modelData.name || "")
                                            color: Theme.textEmphasis
                                            fontSize: Theme.fontSizeXs
                                            fontWeight: Theme.weightEmphasis
                                            elideRight: true
                                        }
                                        MPill {
                                            label: String(extSrvRow.modelData.transport || "").toUpperCase()
                                            active: false
                                        }
                                    }
                                    MText {
                                        Layout.fillWidth: true
                                        text: String(extSrvRow.modelData.transport) === "stdio"
                                            ? String(extSrvRow.modelData.command || "")
                                            : String(extSrvRow.modelData.endpoint || "")
                                        color: Theme.textMuted
                                        fontFamily: Theme.fontMono
                                        fontSize: Theme.fontSizeXs
                                        elideRight: true
                                    }
                                }

                                MButton {
                                    text: "测试连接"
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
}
