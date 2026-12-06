// CommandPaletteModal.qml — Raycast 级全局快跳与命令面板（Ctrl+P / J）：秒跳文件夹/智能集合/标签/白板/工具
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: palRoot

    property bool open: false
    property string query: ""
    property int activeIdx: 0
    property var selectedAssetIds: []

    signal closed()
    signal triggerAction(string actionId)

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

        function pushIfMatch(kind, id, title, subtitle, badge) {
            if (q.length === 0
                || title.toLowerCase().indexOf(q) >= 0
                || subtitle.toLowerCase().indexOf(q) >= 0
                || badge.toLowerCase().indexOf(q) >= 0) {
                out.push({ kind: kind, id: id, title: title, subtitle: subtitle, badge: badge })
            }
        }

        // 1. 高频工具与动作
        const actions = [
            { id: "shuffle", title: "随机漫游灵感", sub: "用随机种子打乱当前画廊顺序激发灵感", badge: "动作" },
            { id: "duplicates", title: "打开重复与相似图清理工作室", sub: "BLAKE3 精确去重 + 视觉相似度聚类", badge: "工具" },
            { id: "insights", title: "打开素材库健康与存储洞察仪表盘", sub: "格式分布 / 分辨率分层 / 存储占比 / 未打标清理", badge: "工具" },
            { id: "batchExport", title: "批量转码与模板重命名导出", sub: "并行转 PNG/JPG/WebP、长边缩放与模板命名", badge: "工具" },
            { id: "toggleFilterBar", title: "展开 / 收起多维视觉筛选条 (F)", sub: "按格式 / 画幅 / 4K / HDR / CMYK / 星级一键筛选", badge: "筛选" },
            { id: "toggleHue", title: "展开 / 收起色相探索条", sub: "跨目录主色调精确色相检索", badge: "筛选" },
            { id: "toggleTheme", title: "切换 亮室浅色 / 暗房深色 主题 (T)", sub: "零布局抖动热切换", badge: "主题" },
            { id: "import", title: "导入素材 / 文件夹 / Eagle 库", sub: "支持托管复制与非破坏性本地索引", badge: "导入" },
            { id: "sync", title: "多库切换与增量同步", sub: "多设备增量同步", badge: "同步" },
            { id: "plugins", title: "管理扩展插件与元信息检查器", sub: "独立进程插件与全格式增强", badge: "插件" },
            { id: "resetFilters", title: "复位全部筛选并回到全部素材", sub: "清空搜索、分面、标签与星级", badge: "重置" },
            { id: "section:orphans", title: "查看未分类素材", sub: "尚未归入任何文件夹的素材", badge: "视图" },
            { id: "section:untagged", title: "查看未打标素材", sub: "快速整理未加标签的素材", badge: "视图" },
            { id: "section:trash", title: "打开回收站", sub: "恢复或永久清理软删除素材", badge: "视图" }
        ]
        for (let i = 0; i < actions.length; ++i) {
            pushIfMatch("action", actions[i].id, actions[i].title, actions[i].sub, actions[i].badge)
        }

        // 1.5 已启用插件贡献的命令面板动作
        const pActions = PluginController.commandPaletteActions || []
        for (let i = 0; i < pActions.length; ++i) {
            const pa = pActions[i]
            const pid = String(pa.pluginId || "")
            const aid = String(pa.id || "")
            const title = String(pa.title || aid)
            const sub = (pa.description && String(pa.description).length > 0)
                ? (String(pa.pluginName || pid) + " · " + String(pa.description))
                : ("运行插件动作 · " + String(pa.pluginName || pid))
            if (q.length === 0
                || title.toLowerCase().indexOf(q) >= 0
                || sub.toLowerCase().indexOf(q) >= 0
                || pid.toLowerCase().indexOf(q) >= 0
                || "插件".indexOf(q) >= 0) {
                out.push({
                    kind: "pluginAction",
                    id: pid + "::" + aid,
                    pluginId: pid,
                    actionId: aid,
                    title: title,
                    subtitle: sub,
                    badge: "插件"
                })
            }
        }

        // 2. 文件夹快跳
        const folders = LibraryController.flatFolders || []
        for (let i = 0; i < folders.length; ++i) {
            const f = folders[i]
            pushIfMatch("folder", String(f.id), String(f.name), "跳转至文件夹 · " + Number(f.totalCount || 0) + " 项", "文件夹")
        }

        // 3. 智能集合快跳
        const smarts = LibraryController.smartFolders || []
        for (let i = 0; i < smarts.length; ++i) {
            const sf = smarts[i]
            pushIfMatch("smart", String(sf.id), String(sf.name), String(sf.queryText || ""), "智能")
        }

        // 4. 自由白板快跳
        const boards = LibraryController.boards || []
        for (let i = 0; i < boards.length; ++i) {
            const b = boards[i]
            pushIfMatch("board", String(b.id), String(b.name), "打开自由白板 · " + Number(b.nodeCount || 0) + " 节点", "白板")
        }

        // 5. 高频标签快筛
        const tags = LibraryController.tags || []
        for (let i = 0; i < Math.min(tags.length, 40); ++i) {
            const t = tags[i]
            pushIfMatch("tag", String(t.id), "#" + String(t.name), "按标签筛选 · " + Number(t.assetCount || 0) + " 项", "标签")
        }

        return out.slice(0, 18)
    }

    function executeItem(item: var): void {
        if (!item) return
        const k = String(item.kind)
        const id = String(item.id)
        palRoot.closePalette()
        if (k === "folder") {
            AppShellController.activePage = "gallery"
            LibraryController.selectSection("folder", id)
        } else if (k === "smart") {
            AppShellController.activePage = "gallery"
            LibraryController.selectSmartFolder(id)
        } else if (k === "board") {
            AppShellController.activePage = "board"
            BoardController.openBoard(id)
        } else if (k === "tag") {
            AppShellController.activePage = "gallery"
            LibraryController.toggleTagFilter(id)
        } else if (k === "pluginAction") {
            PluginController.runAction(
                String(item.pluginId || ""),
                String(item.actionId || ""),
                palRoot.selectedAssetIds || [],
                ({}),
                "commandPalette"
            )
        } else if (k === "action") {
            if (id.indexOf("section:") === 0) {
                AppShellController.activePage = "gallery"
                LibraryController.selectSection(id.substring(8))
            } else {
                palRoot.triggerAction(id)
            }
        }
    }

    readonly property var items: palRoot.open ? palRoot.filteredItems() : []

    anchors.fill: parent
    z: 92
    visible: palRoot.open

    Rectangle {
        anchors.fill: parent
        color: Theme.overlayScrim
        MouseArea {
            anchors.fill: parent
            onClicked: palRoot.closePalette()
        }
    }

    Item {
        id: card
        anchors.horizontalCenter: parent.horizontalCenter
        y: Math.max(54, parent.height * 0.12)
        width: Math.min(600, parent.width - 40)
        height: Math.min(480, col.implicitHeight + 20)

        GlassSurface {
            anchors.fill: parent
            enableBackdropBlur: false
            tintColor: Theme.bgPopover
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusInspector
            enableShadow: true
            enableHighlight: true
        }

        MouseArea { anchors.fill: parent }

        Item {
            anchors.fill: parent
            clip: true

            ColumnLayout {
                id: col
                anchors.fill: parent
                anchors.margins: 10
                spacing: 8

            // 顶部模糊检索输入框
            Rectangle {
                Layout.fillWidth: true
                implicitHeight: 38
                radius: Theme.radiusSm
                color: Theme.bgInputFocus
                border.width: 1
                border.color: Theme.accentRing

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 10
                    anchors.rightMargin: 10
                    spacing: 8

                    MIcon { Layout.alignment: Qt.AlignVCenter; name: "command"; size: 15; color: Theme.accentText }

                    TextInput {
                        id: searchField
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignVCenter
                        selectByMouse: true
                        color: Theme.textBody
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
                        onTextEdited: {
                            palRoot.query = text
                            palRoot.activeIdx = 0
                        }
                        Keys.onUpPressed: {
                            if (palRoot.items.length > 0) {
                                palRoot.activeIdx = (palRoot.activeIdx - 1 + palRoot.items.length) % palRoot.items.length
                            }
                        }
                        Keys.onDownPressed: {
                            if (palRoot.items.length > 0) {
                                palRoot.activeIdx = (palRoot.activeIdx + 1) % palRoot.items.length
                            }
                        }
                        Keys.onReturnPressed: {
                            if (palRoot.activeIdx >= 0 && palRoot.activeIdx < palRoot.items.length) {
                                palRoot.executeItem(palRoot.items[palRoot.activeIdx])
                            }
                        }
                        Keys.onEscapePressed: palRoot.closePalette()

                        MText {
                            anchors.verticalCenter: parent.verticalCenter
                            visible: searchField.text.length === 0
                            text: "快跳任意文件夹、标签、白板，或执行快捷命令..."
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }
                    }

                    Text {
                        text: "↑↓ · ↵"
                        color: Theme.textMuted
                        font.family: Theme.fontMono
                        font.pixelSize: Theme.fontSizeXs
                    }
                }
            }

            // 结果列表
            Flickable {
                Layout.fillWidth: true
                Layout.fillHeight: true
                Layout.preferredHeight: Math.min(390, listCol.implicitHeight)
                contentHeight: listCol.implicitHeight
                clip: true
                boundsBehavior: Flickable.StopAtBounds

                ColumnLayout {
                    id: listCol
                    width: parent.width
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
                            color: rowItem.isCurrent ? Theme.accentSoft : (rowMouse.containsMouse ? Theme.bgHover : "transparent")
                            border.width: rowItem.isCurrent ? 1 : 0
                            border.color: Theme.accentRing

                            RowLayout {
                                anchors.fill: parent
                                anchors.leftMargin: 10
                                anchors.rightMargin: 10
                                spacing: 8

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 1

                                    MText {
                                        Layout.fillWidth: true
                                        text: String(rowItem.modelData.title)
                                        color: rowItem.isCurrent ? Theme.accentText : Theme.textBody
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
                                    implicitWidth: badgeLbl.implicitWidth + 10
                                    implicitHeight: 20
                                    radius: Theme.radiusXs
                                    color: Theme.bgChip
                                    Text {
                                        id: badgeLbl
                                        anchors.centerIn: parent
                                        text: String(rowItem.modelData.badge)
                                        color: Theme.textMuted
                                        font.family: Theme.fontMono
                                        font.pixelSize: Theme.fontSizeXs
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
