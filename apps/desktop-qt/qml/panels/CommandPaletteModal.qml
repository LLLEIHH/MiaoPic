// CommandPaletteModal.qml — Monolith Glass 全局快跳与命令面板（Ctrl+P / J）：秒跳文件夹/智能集合/标签/白板/工具
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: palRoot

    property bool open: false
    property Item backdropSource: null
    property string query: ""
    property int activeIdx: 0
    property var selectedAssetIds: []

    signal closed()
    signal triggerAction(string actionId)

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
                title: "批量导出已选中的 " + selCount + " 项素材",
                sub: "并行转码 PNG/JPG/WebP、长边缩放与模板重命名",
                badge: "导出"
            })
        }
        if (libOpen && LibraryController.countAll > 0) {
            list.push({
                id: "shuffle",
                icon: "shuffle",
                title: "随机漫游灵感",
                sub: "用随机种子打乱当前画廊顺序激发灵感",
                badge: "动作"
            })
        }
        if (libOpen) {
            list.push({
                id: "duplicates",
                icon: "duplicates",
                title: "重复与相似图清理工作室",
                sub: "BLAKE3 精确去重 + pHash 视觉相似度聚类",
                badge: "工具"
            })
            list.push({
                id: "insights",
                icon: "chart",
                title: "素材库健康与存储洞察",
                sub: "格式分布 / 分辨率分层 / 存储占比与清理入口",
                badge: "工具"
            })
        }

        list.push({
            id: "toggleFilterBar",
            icon: "filter",
            title: "展开 / 收起多维视觉筛选条 (" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqToggleFilterBar) + ")",
            sub: "按格式 / 画幅 / 4K / HDR / CMYK / 星级一键筛选",
            badge: "筛选"
        })
        list.push({
            id: "toggleHue",
            icon: "palette",
            title: "展开 / 收起色相探索条",
            sub: "跨目录主色调精确色相检索",
            badge: "筛选"
        })
        list.push({
            id: "toggleTheme",
            icon: Theme.isDark ? "sun" : "moon",
            title: "切换亮室浅色 / 暗房深色主题 (" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqToggleTheme) + ")",
            sub: "零布局抖动热切换",
            badge: "主题"
        })
        if (libOpen && !readOnly) {
            list.push({
                id: "import",
                icon: "import",
                title: "导入素材 / 文件夹 / Eagle 库",
                sub: "支持托管复制与非破坏性本地索引",
                badge: "导入"
            })
        }
        list.push({
            id: "libraryManager",
            icon: "folder",
            title: "切换或管理素材库",
            sub: "打开、新建或切换历史素材库",
            badge: "素材库"
        })
        if (libOpen && SyncController.syncSupported) {
            list.push({
                id: "sync",
                icon: "sync",
                title: "多设备增量同步",
                sub: "配置远端共享目录与增量同步策略",
                badge: "同步"
            })
        }
        list.push({
            id: "plugins",
            icon: "plugins",
            title: "打开插件管理",
            sub: "管理扩展插件与 L3 原生编解码扩展",
            badge: "插件"
        })
        list.push({
            id: "preferences",
            icon: "settings",
            title: "打开偏好设置与快捷键",
            sub: "外观主题、画廊密度、色彩管理、性能与自定义快捷键",
            badge: "设置"
        })
        list.push({
            id: "resetFilters",
            icon: "refresh",
            title: "复位全部筛选并回到全部素材",
            sub: "清空搜索词、视觉分面、标签与星级筛选",
            badge: "重置"
        })
        if (libOpen) {
            list.push({
                id: "section:orphans",
                icon: "orphans",
                title: "查看未分类素材",
                sub: "尚未归入任何文件夹的素材 · " + LibraryController.countOrphans + " 项",
                badge: "视图"
            })
            list.push({
                id: "section:untagged",
                icon: "tag",
                title: "查看未打标素材",
                sub: "快速整理未加标签的素材 · " + LibraryController.countUntagged + " 项",
                badge: "视图"
            })
            if (!isIndexed || LibraryController.countTrashed > 0) {
                list.push({
                    id: "section:trash",
                    icon: "trash",
                    title: "打开回收站",
                    sub: "恢复或永久清理软删除素材 · " + LibraryController.countTrashed + " 项",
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

        // 2~5. 文件夹 / 智能集合 / 白板 / 高频标签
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
            AppShellController.activePage = "board"
            BoardController.openBoard(id)
            palRoot.closePalette()
        } else if (k === "tag") {
            palRoot.triggerAction("closeLightbox")
            AppShellController.activePage = "gallery"
            LibraryController.toggleTagFilter(id)
            palRoot.closePalette()
        } else if (k === "pluginAction") {
            palRoot.closePalette()
            PluginController.runAction(pluginId, actionId, assetIds, ({}), "commandPalette")
        } else if (k === "action") {
            palRoot.triggerAction(id)
            palRoot.closePalette()
        }
    }

    readonly property var items: palRoot.open ? palRoot.filteredItems() : []

    onActiveIdxChanged: {
        const rowH = 45
        const topY = palRoot.activeIdx * rowH
        const botY = topY + 42
        if (topY < resultFlick.contentY) {
            resultFlick.contentY = Math.max(0, topY)
        } else if (botY > resultFlick.contentY + resultFlick.height) {
            resultFlick.contentY = Math.min(Math.max(0, resultFlick.contentHeight - resultFlick.height), botY - resultFlick.height)
        }
    }

    anchors.fill: parent
    z: 92
    visible: palRoot.open

    Rectangle {
        anchors.fill: parent
        color: Theme.overlayScrim
        MouseArea {
            anchors.fill: parent
            hoverEnabled: true
            onClicked: palRoot.closePalette()
            onWheel: (wheel) => { wheel.accepted = true }
        }
    }

    Item {
        id: card
        anchors.horizontalCenter: parent.horizontalCenter
        y: Math.max(54, parent.height * 0.12)
        width: Math.min(600, parent.width - 40)
        height: Math.min(500, col.implicitHeight + 22)

        GlassSurface {
            anchors.fill: parent
            backdropSource: palRoot.backdropSource
            enableBackdropBlur: palRoot.backdropSource !== null
            liveBackdrop: true
            tintColor: palRoot.backdropSource !== null
                ? (Theme.isDark ? "#AD121216" : "#C4F4F4F7")
                : Theme.bgPopover
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusInspector
            enableShadow: true
            enableHighlight: true
        }

        MouseArea {
            anchors.fill: parent
            hoverEnabled: true
            onWheel: (wheel) => { wheel.accepted = true }
        }

        Item {
            anchors.fill: parent
            anchors.margins: 1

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
                    color: Theme.isDark ? "#14FFFFFF" : "#33FFFFFF"
                    border.width: 1
                    border.color: Theme.accentRing

                    RowLayout {
                        anchors { fill: parent; leftMargin: 10; rightMargin: 10 }
                        spacing: 8

                        MIcon {
                            Layout.alignment: Qt.AlignVCenter
                            name: "command"
                            size: 15
                            color: Theme.accentText
                        }

                        TextInput {
                            id: searchField
                            Layout.fillWidth: true
                            Layout.alignment: Qt.AlignVCenter
                            selectByMouse: true
                            color: Theme.textPrimary
                            selectionColor: Theme.textSelectionBg
                            selectedTextColor: Theme.textSelectionFg
                            font.family: Theme.fontSans
                            font.pixelSize: Theme.fontSizeMd
                            font.variableAxes: Theme.fontAxesRegular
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

                            MText {
                                anchors.verticalCenter: parent.verticalCenter
                                visible: searchField.text.length === 0
                                text: "快跳任意文件夹、标签、白板，或执行快捷命令..."
                                color: Theme.textMuted; fontSize: Theme.fontSizeXs
                            }
                        }

                        MText { text: "↑↓ · ↵"; color: Theme.textMuted; fontSize: Theme.fontSizeXs; fontFamily: Theme.fontMono }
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
                        spacing: 3

                        Repeater {
                            model: palRoot.items
                            delegate: Rectangle {
                                id: rowItem
                                required property int index
                                required property var modelData
                                readonly property bool isCurrent: index === palRoot.activeIdx

                                Layout.fillWidth: true
                                implicitHeight: 42
                                radius: Theme.radiusSm
                                antialiasing: true
                                color: rowItem.isCurrent ? Theme.accentSoft : "transparent"
                                border.width: rowItem.isCurrent ? 1 : 0
                                border.color: Theme.accentRing
                                Behavior on color { ColorAnimation { duration: 100 } }

                                RowLayout {
                                    anchors { fill: parent; leftMargin: 10; rightMargin: 10 }
                                    spacing: 10

                                    MIcon {
                                        name: String(rowItem.modelData.icon || "command")
                                        size: 15
                                        color: rowItem.isCurrent ? Theme.accentText : Theme.textSecondary
                                    }

                                    ColumnLayout {
                                        Layout.fillWidth: true
                                        Layout.minimumWidth: 0
                                        spacing: 1
                                        MText {
                                            Layout.fillWidth: true
                                            text: String(rowItem.modelData.title)
                                            color: rowItem.isCurrent ? Theme.textPrimary : Theme.textBody
                                            fontSize: Theme.fontSizeSm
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
                                        radius: 6
                                        color: "transparent"
                                        border.width: 1
                                        border.color: rowItem.isCurrent
                                            ? Theme.accentRing
                                            : (Theme.isDark ? "#22FFFFFF" : "#1F0F172A")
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
                            text: "未找到匹配的文件夹、标签或命令"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }
                    }
                }
            }
        }
    }
}
