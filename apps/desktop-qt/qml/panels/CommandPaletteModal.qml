// CommandPaletteModal.qml — Monolith Glass 全局快跳与命令面板（Ctrl+P / J）：秒跳文件夹/智能文件夹/标签/白板/工具
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

MGlassSplitModal {
    id: palRoot

    property string query: ""
    property int activeIdx: 0
    property var selectedAssetIds: []

    signal triggerAction(string actionId)

    splitLayout: false
    z: 92
    maxModalWidth: 640
    maxModalHeight: 540
    horizontalMargin: 40
    topOffset: Math.max(54, palRoot.height * 0.12)
    explicitHeight: col.implicitHeight + 22
    fallbackTintColor: Theme.bgPopover

    onClosed: palRoot.open = false

    // 根据当前素材库与选中上下文动态构建有效命令列表（自动剔除不可用或过时项）
    function currentBuiltInActions(): var {
        const list = []
        const selCount = palRoot.selectedAssetIds ? palRoot.selectedAssetIds.length : 0
        const libOpen = LibraryController.libraryOpen
        const readOnly = LibraryController.readOnly
        const isIndexed = LibraryController.libraryMode === "indexed"

        if (selCount > 0) {
            list.push({
                id: "batchExport",
                icon: "export",
                title: "批量导出已选的 " + selCount + " 项",
                sub: "转码格式、缩放尺寸与批量命名",
                badge: "导出"
            })
            if (!readOnly) {
                list.push({
                    id: "rescanSelectedMeta",
                    icon: "refresh",
                    title: "解析已选 " + selCount + " 项的 EXIF / AI 参数",
                    sub: "提取相机拍摄参数、AI 生成提示词、LoRA 与 C2PA 凭证",
                    badge: "解析"
                })
            }
        }
        if (libOpen && LibraryController.countAll > 0) {
            list.push({
                id: "shuffle",
                icon: "shuffle",
                title: "随机浏览",
                sub: "打乱当前画廊顺序",
                badge: "动作"
            })
        }
        if (libOpen) {
            if (!readOnly) {
                list.push({
                    id: "rescanAllMeta",
                    icon: "refresh",
                    title: "全库补扫 EXIF / AI 生成参数",
                    sub: "扫描未解析、版本过期或已变更的图片与相机 RAW 原片",
                    badge: "解析"
                })
            }
            list.push({
                id: "duplicates",
                icon: "duplicates",
                title: "重复与相似图清理",
                sub: "查找完全重复或画面相似的图片",
                badge: "工具"
            })
            list.push({
                id: "culling",
                icon: "duplicates",
                title: "近似废片选优工作室",
                sub: "视觉向量聚类 + 拉普拉斯清晰度评分，安全收拢或标记 AI-待清理",
                badge: "AI"
            })
            list.push({
                id: "suggestedTags",
                icon: "tag",
                title: "AI 建议新标签审核池",
                sub: "审核被受控词表拦截的候选新标签（采纳 / 映射 / 忽略）",
                badge: "AI"
            })
            list.push({
                id: "diffProposals",
                icon: "check",
                title: "AI 变更预览（先审后改）",
                sub: "查看并审批待提交的 MCP / AI 批量整理提案",
                badge: "AI"
            })
            list.push({
                id: "referencePacks",
                icon: "folder",
                title: "多模态参考包（ReferencePack）",
                sub: "管理角色/风格/光影参考包，导出拼图+JSON 或投喂 ComfyUI",
                badge: "AI"
            })
            list.push({
                id: "watchInboxes",
                icon: "import",
                title: "外部目录自动入库（Watch Inbox）",
                sub: "监听 ComfyUI / A1111 输出目录，自动入库并解析 AI 参数",
                badge: "AI"
            })
            list.push({
                id: "insights",
                icon: "chart",
                title: "素材库统计",
                sub: "查看格式、分辨率与存储分布",
                badge: "工具"
            })
        }

        list.push({
            id: "toggleFilterBar",
            icon: "filter",
            title: "筛选条 (" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqToggleFilterBar) + ")",
            sub: "按格式、画幅、分辨率与星级筛选",
            badge: "筛选"
        })
        list.push({
            id: "toggleHue",
            icon: "palette",
            title: "色相筛选条",
            sub: "按主色调筛选素材",
            badge: "筛选"
        })
        list.push({
            id: "toggleTheme",
            icon: Theme.isDark ? "sun" : "moon",
            title: "切换深色 / 浅色主题 (" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqToggleTheme) + ")",
            sub: "切换界面外观",
            badge: "主题"
        })
        if (libOpen && !readOnly) {
            list.push({
                id: "import",
                icon: "import",
                title: "导入素材",
                sub: "导入图片、文件夹或 Eagle 库",
                badge: "导入"
            })
        }
        list.push({
            id: "libraryManager",
            icon: "folder",
            title: "素材库管理",
            sub: "打开、新建或切换素材库",
            badge: "素材库"
        })
        if (libOpen && SyncController.syncSupported) {
            list.push({
                id: "sync",
                icon: "sync",
                title: "多设备同步",
                sub: "配置同步目录与自动同步",
                badge: "同步"
            })
        }
        list.push({
            id: "plugins",
            icon: "plugins",
            title: "插件管理",
            sub: "管理扩展插件与格式编解码",
            badge: "插件"
        })
        list.push({
            id: "preferences",
            icon: "settings",
            title: "偏好设置",
            sub: "外观、画廊、色彩、AI 与快捷键",
            badge: "设置"
        })
        list.push({
            id: "resetFilters",
            icon: "refresh",
            title: "重置全部筛选",
            sub: "清空搜索、标签与筛选条件",
            badge: "重置"
        })
        if (libOpen) {
            list.push({
                id: "section:orphans",
                icon: "orphans",
                title: "未分类素材",
                sub: LibraryController.countOrphans + " 项",
                badge: "视图"
            })
            list.push({
                id: "section:untagged",
                icon: "tag",
                title: "未打标素材",
                sub: LibraryController.countUntagged + " 项",
                badge: "视图"
            })
            if (!isIndexed || LibraryController.countTrashed > 0) {
                list.push({
                    id: "section:trash",
                    icon: "trash",
                    title: "回收站",
                    sub: LibraryController.countTrashed + " 项",
                    badge: "视图"
                })
            }
        }
        return list
    }

    function openPalette(): void {
        palRoot.query = ""
        palRoot.activeIdx = 0
        searchField.text = ""
        palRoot.open = true
        palRoot.bumpGlassCapture()
        searchField.forceActiveFocus()
    }

    function closePalette(): void {
        if (!palRoot.open) return
        palRoot.open = false
        palRoot.closed()
    }

    function filteredItems(): var {
        const q = palRoot.query.trim().toLowerCase()
        const out = []
        const selCount = palRoot.selectedAssetIds ? palRoot.selectedAssetIds.length : 0

        function pushIfMatch(kind, id, icon, title, subtitle, badge, extra) {
            const hay = (title + " " + subtitle + " " + badge + " " + (extra && extra.extraSearch ? extra.extraSearch : "")).toLowerCase()
            if (q.length === 0 || hay.indexOf(q) >= 0) {
                const entry = { kind: kind, id: id, icon: icon, title: title, subtitle: subtitle, badge: badge }
                if (extra) {
                    if (extra.pluginId) entry.pluginId = extra.pluginId
                    if (extra.actionId) entry.actionId = extra.actionId
                }
                out.push(entry)
            }
        }

        // 1. 有效内置高频命令
        const actions = palRoot.currentBuiltInActions()
        for (let i = 0; i < actions.length; ++i) {
            const a = actions[i]
            pushIfMatch("action", a.id, a.icon, a.title, a.sub, a.badge, null)
        }

        // 1.5 已启用插件贡献的命令面板动作（按当前选中数过滤不可执行项）
        const pActions = PluginController.commandPaletteActions || []
        for (let i = 0; i < pActions.length; ++i) {
            const pa = pActions[i]
            const selReq = String(pa.selection || "any").toLowerCase()
            if ((selReq === "single" || selReq === "multiple") && selCount === 0) continue
            if (selReq === "single" && selCount > 1) continue
            const pid = String(pa.pluginId || "")
            const aid = String(pa.id || "")
            const sub = (pa.description && String(pa.description).length > 0)
                ? (String(pa.pluginName || pid) + " · " + String(pa.description))
                : ("运行插件动作 · " + String(pa.pluginName || pid))
            pushIfMatch("pluginAction", pid + "::" + aid, "plugins", String(pa.title || aid), sub, "插件", {
                pluginId: pid, actionId: aid, extraSearch: pid
            })
        }

        // 2~5. 文件夹 / 智能文件夹 / 白板 / 高频标签
        const folders = LibraryController.flatFolders || []
        for (let i = 0; i < folders.length; ++i) {
            const f = folders[i]
            pushIfMatch("folder", String(f.id), "folder", String(f.name), "跳转至文件夹 · " + Number(f.totalCount || 0) + " 项", "文件夹", null)
        }
        const smarts = LibraryController.smartFolders || []
        for (let i = 0; i < smarts.length; ++i) {
            const sf = smarts[i]
            pushIfMatch("smart", String(sf.id), "smart", String(sf.name), String(sf.queryText || ""), "智能", null)
        }
        const boards = LibraryController.boards || []
        for (let i = 0; i < boards.length; ++i) {
            const b = boards[i]
            pushIfMatch("board", String(b.id), "board", String(b.name), "打开自由白板 · " + Number(b.nodeCount || 0) + " 节点", "白板", null)
        }
        const tags = LibraryController.tags || []
        for (let i = 0; i < Math.min(tags.length, 40); ++i) {
            const t = tags[i]
            pushIfMatch("tag", String(t.id), "tag", "#" + String(t.name), "按标签筛选 · " + Number(t.assetCount || 0) + " 项", "标签", null)
        }

        return out.slice(0, 40)
    }

    // 关键修复：先派发动作/信号，再关闭命令面板，避免 ModalLoader 同步销毁导致 triggerAction 信号断连无响应
    function executeItem(item: var): void {
        if (!item) return
        const k = String(item.kind)
        const id = String(item.id)
        const pluginId = item.pluginId ? String(item.pluginId) : ""
        const actionId = item.actionId ? String(item.actionId) : ""
        const assetIds = palRoot.selectedAssetIds ? palRoot.selectedAssetIds.slice() : []

        if (k === "folder") {
            palRoot.triggerAction("closeLightbox")
            AppShellController.activePage = "gallery"
            LibraryController.selectSection("folder", id)
            palRoot.closePalette()
        } else if (k === "smart") {
            palRoot.triggerAction("closeLightbox")
            AppShellController.activePage = "gallery"
            LibraryController.selectSmartFolder(id)
            palRoot.closePalette()
        } else if (k === "board") {
            palRoot.triggerAction("closeLightbox")
            if (!AppShellController.boardDetached) {
                AppShellController.activePage = "board"
            }
            BoardController.openBoard(id)
            palRoot.closePalette()
        } else if (k === "tag") {
            palRoot.triggerAction("closeLightbox")
            AppShellController.activePage = "gallery"
            LibraryController.toggleTagFilter(id)
            palRoot.closePalette()
        } else if (k === "pluginAction") {
            PluginController.runAction(pluginId, actionId, assetIds, ({}), "commandPalette")
            palRoot.closePalette()
        } else if (k === "action") {
            palRoot.triggerAction(id)
            palRoot.closePalette()
        }
    }

    readonly property var items: palRoot.open ? palRoot.filteredItems() : []

    onActiveIdxChanged: {
        const rowH = 54
        const topY = palRoot.activeIdx * rowH
        const botY = topY + 50
        if (topY < resultFlick.contentY) {
            resultFlick.contentY = Math.max(0, topY)
        } else if (botY > resultFlick.contentY + resultFlick.height) {
            resultFlick.contentY = Math.min(Math.max(0, resultFlick.contentHeight - resultFlick.height), botY - resultFlick.height)
        }
    }

    ColumnLayout {
        id: col
        anchors { fill: parent; margins: 10 }
        spacing: 8

        // 顶部模糊检索输入框（通透圆角线框）
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: 38
            radius: Theme.radiusSm
            antialiasing: true
            color: Theme.bgInput
            border.width: 1
            border.color: Theme.accentRing

            RowLayout {
                anchors { fill: parent; leftMargin: 10; rightMargin: 10 }
                spacing: 8

                MIcon {
                    Layout.alignment: Qt.AlignVCenter
                    name: "command"
                    size: 16
                    color: Theme.accentText
                }

                Item {
                    Layout.fillWidth: true
                    Layout.fillHeight: true

                    TextInput {
                        id: searchField
                        anchors.fill: parent
                        verticalAlignment: TextInput.AlignVCenter
                        selectByMouse: true
                        color: Theme.textPrimary
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        font.family: Theme.fontSans
                        font.pixelSize: Theme.fontSizeMd
                        font.weight: Theme.weightRegular
                        font.hintingPreference: Font.PreferNoHinting
                        clip: true
                        Binding {
                            target: searchField
                            property: "text"
                            value: palRoot.query
                            when: !searchField.activeFocus
                            restoreMode: Binding.RestoreNone
                        }
                        onTextEdited: { palRoot.query = text; palRoot.activeIdx = 0 }
                        Keys.onUpPressed: if (palRoot.items.length > 0) palRoot.activeIdx = (palRoot.activeIdx - 1 + palRoot.items.length) % palRoot.items.length
                        Keys.onDownPressed: if (palRoot.items.length > 0) palRoot.activeIdx = (palRoot.activeIdx + 1) % palRoot.items.length
                        Keys.onReturnPressed: if (palRoot.activeIdx >= 0 && palRoot.activeIdx < palRoot.items.length) palRoot.executeItem(palRoot.items[palRoot.activeIdx])
                        Keys.onEscapePressed: palRoot.closePalette()
                    }

                    MText {
                        anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter }
                        visible: searchField.text.length === 0
                        text: "搜索文件夹、标签、白板或命令..."
                        color: Theme.textMuted; fontSize: Theme.fontSizeXs
                        elideRight: true
                    }
                }

                MText { Layout.alignment: Qt.AlignVCenter; text: "↑↓ · ↵"; color: Theme.textMuted; fontSize: Theme.fontSizeXs; fontFamily: Theme.fontMono }
            }
        }

        // 结果列表
        Flickable {
            id: resultFlick
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.preferredHeight: Math.min(410, listCol.implicitHeight)
            contentWidth: width - (resultVBar.visible ? 8 : 0)
            contentHeight: listCol.implicitHeight
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            ScrollBar.vertical: MScrollBar { id: resultVBar }

            ColumnLayout {
                id: listCol
                width: resultFlick.contentWidth
                spacing: 4

                Repeater {
                    model: palRoot.items
                    delegate: Rectangle {
                        id: rowItem
                        required property int index
                        required property var modelData
                        readonly property bool isCurrent: index === palRoot.activeIdx

                        Layout.fillWidth: true
                        implicitHeight: 50
                        radius: Theme.radiusSm
                        antialiasing: true
                        color: rowItem.isCurrent ? Theme.accentSoft : "transparent"
                        border.width: rowItem.isCurrent ? 1 : 0
                        border.color: Theme.accentRing
                        Behavior on color { ColorAnimation { duration: Theme.animMicro } }

                        Rectangle {
                            visible: rowItem.isCurrent
                            anchors { left: parent.left; leftMargin: 2; verticalCenter: parent.verticalCenter }
                            width: 3; height: 18; radius: 1.5; color: Theme.accent
                        }

                        RowLayout {
                            anchors { fill: parent; leftMargin: 12; rightMargin: 10 }
                            spacing: 10

                            MIcon {
                                Layout.alignment: Qt.AlignVCenter
                                name: String(rowItem.modelData.icon || "command")
                                size: 16
                                color: rowItem.isCurrent ? Theme.accentText : Theme.textSecondary
                            }

                            ColumnLayout {
                                Layout.fillWidth: true
                                Layout.minimumWidth: 0
                                spacing: 3
                                MText {
                                    Layout.fillWidth: true
                                    text: String(rowItem.modelData.title)
                                    color: rowItem.isCurrent ? Theme.textPrimary : Theme.textBody
                                    fontSize: Theme.fontSizeMd
                                    fontWeight: rowItem.isCurrent ? Theme.weightEmphasis : Theme.weightRegular
                                    elideRight: true
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: String(rowItem.modelData.subtitle)
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    elideRight: true
                                }
                            }

                            Rectangle {
                                implicitWidth: badgeLbl.implicitWidth + 12
                                implicitHeight: 20
                                radius: 10
                                color: rowItem.isCurrent ? Theme.accentSoft : Theme.bgChip
                                border.width: 0
                                MText {
                                    id: badgeLbl
                                    anchors.centerIn: parent
                                    text: String(rowItem.modelData.badge)
                                    color: rowItem.isCurrent ? Theme.accentText : Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                }
                            }
                        }

                        MouseArea {
                            id: rowMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onEntered: palRoot.activeIdx = rowItem.index
                            onClicked: palRoot.executeItem(rowItem.modelData)
                        }
                    }
                }

                MText {
                    visible: palRoot.items.length === 0
                    Layout.alignment: Qt.AlignHCenter
                    Layout.topMargin: 24
                    Layout.bottomMargin: 24
                    text: "未找到匹配项"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
            }
        }
    }
}
