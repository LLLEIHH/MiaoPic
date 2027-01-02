pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

/// MiaoPic v3 插件管理器（基于 MGlassSplitModal + MSlidingNavGroup：左侧导航与导入快捷栏 + 右侧搜索/视图切换/分类胶囊/卡片列表与分页）。
MGlassSplitModal {
    id: modalRoot

    property var selectedAssetIds: []
    property var pendingImportPreview: null
    property bool hasPendingPreview: false
    property string initialSection: "all"
    property string focusPluginId: ""

    property string activeSection: "all"      // "all" | "enabled" | "sidecar" | "l3" | "store"
    property string activeCategory: "all"     // local: "all"|"official"|"thirdparty"|"meta"|"l3" · store: "all"|"official"|"import-export"|"meta"|"updates"
    property string searchQuery: ""
    property string viewMode: "list"          // "list" | "grid"
    property int currentPage: 0
    readonly property int pageSize: viewMode === "grid" ? 6 : 5
    readonly property bool isStoreView: modalRoot.activeSection === "store"
    // 按插件 ID 持久保存展开态与未保存草稿，避免启停开关触发模型刷新后销毁卡片展开状态
    property var expandedDetailsMap: ({})
    property var expandedStoreDetailsMap: ({})
    property var expandedSettingsMap: ({})
    property var draftSettingsByPlugin: ({})

    splitLayout: true
    sidebarIcon: "puzzle"
    sidebarTitle: "插件管理"

    readonly property var sidecarPlugins: PluginController.plugins ? PluginController.plugins : []
    readonly property var l3Codecs: (PluginController.l3CodecStatus && PluginController.l3CodecStatus.codecs)
        ? PluginController.l3CodecStatus.codecs : []
    readonly property var l3Rejected: (PluginController.l3CodecStatus && PluginController.l3CodecStatus.rejected)
        ? PluginController.l3CodecStatus.rejected : []

    readonly property int enabledCount: {
        let count = modalRoot.l3Codecs.length
        for (let i = 0; i < modalRoot.sidecarPlugins.length; ++i) {
            if (modalRoot.sidecarPlugins[i].enabled !== false) count += 1
        }
        return count
    }

    // 将 Sidecar 插件与 L3 原生编解码插件合并为统一卡片数据集
    readonly property var allItems: {
        const list = []
        for (let i = 0; i < modalRoot.sidecarPlugins.length; ++i) {
            const p = Object.assign({}, modalRoot.sidecarPlugins[i])
            p.isL3 = false
            list.push(p)
        }
        for (let j = 0; j < modalRoot.l3Codecs.length; ++j) {
            const c = Object.assign({}, modalRoot.l3Codecs[j])
            c.isL3 = true
            c.id = "l3." + String(c.name || j)
            c.enabled = true
            c.entryResolved = true
            list.push(c)
        }
        return list
    }

    readonly property var filteredItems: {
        const q = modalRoot.searchQuery.trim().toLowerCase()
        const out = []
        for (let i = 0; i < modalRoot.allItems.length; ++i) {
            const item = modalRoot.allItems[i]
            const isL3 = item.isL3 === true

            // 1. 左侧导航分区过滤
            if (modalRoot.activeSection === "enabled" && item.enabled === false) continue
            if (modalRoot.activeSection === "sidecar" && isL3) continue
            if (modalRoot.activeSection === "l3" && !isL3) continue

            // 2. 顶部分类胶囊过滤
            if (modalRoot.activeCategory === "official" && (isL3 || item.official !== true)) continue
            if (modalRoot.activeCategory === "thirdparty" && (isL3 || item.official === true)) continue
            if (modalRoot.activeCategory === "meta") {
                const hasMeta = !isL3 && ((item.searchFields && item.searchFields.length > 0)
                    || (item.inspectorPanels && item.inspectorPanels.length > 0)
                    || String(item.id || "").toLowerCase().indexOf("exif") >= 0
                    || String(item.id || "").toLowerCase().indexOf("ai") >= 0)
                if (!hasMeta) continue
            }
            if (modalRoot.activeCategory === "l3" && !isL3) continue

            // 3. 关键词即时检索（名称 / ID / 作者 / 描述 / 编解码扩展名）
            if (q.length > 0) {
                const hay = (
                    String(item.name || "") + " " +
                    String(item.id || "") + " " +
                    String(item.author || "") + " " +
                    String(item.description || "") + " " +
                    (item.decodeExts ? item.decodeExts.join(" ") : "") + " " +
                    (item.encodeExts ? item.encodeExts.join(" ") : "")
                ).toLowerCase()
                if (hay.indexOf(q) < 0) continue
            }

            out.push(item)
        }
        return out
    }

    readonly property var storeItems: PluginStoreController.items ? PluginStoreController.items : []

    readonly property var filteredStoreItems: {
        const q = modalRoot.searchQuery.trim().toLowerCase()
        const out = []
        for (let i = 0; i < modalRoot.storeItems.length; ++i) {
            const item = modalRoot.storeItems[i]
            const cat = String(item.category || "").toLowerCase()

            if (modalRoot.activeCategory === "official" && item.official !== true) continue
            if (modalRoot.activeCategory === "import-export" && cat !== "import-export") continue
            if (modalRoot.activeCategory === "meta" && cat !== "ai" && cat !== "metadata") continue
            if (modalRoot.activeCategory === "updates" && item.isUpdateAvailable !== true) continue

            if (q.length > 0) {
                const hay = (
                    String(item.name || "") + " " +
                    String(item.id || "") + " " +
                    String(item.author || "") + " " +
                    String(item.summary || "") + " " +
                    String(item.description || "") + " " +
                    (item.tags ? item.tags.join(" ") : "")
                ).toLowerCase()
                if (hay.indexOf(q) < 0) continue
            }
            out.push(item)
        }
        return out
    }

    readonly property int activeFilteredCount: modalRoot.isStoreView
        ? modalRoot.filteredStoreItems.length
        : modalRoot.filteredItems.length
    readonly property int totalPages: Math.max(1, Math.ceil(modalRoot.activeFilteredCount / modalRoot.pageSize))
    readonly property int safePage: Math.max(0, Math.min(modalRoot.currentPage, modalRoot.totalPages - 1))
    readonly property var pagedItems: {
        const start = modalRoot.safePage * modalRoot.pageSize
        return modalRoot.filteredItems.slice(start, start + modalRoot.pageSize)
    }
    readonly property var pagedStoreItems: {
        const start = modalRoot.safePage * modalRoot.pageSize
        return modalRoot.filteredStoreItems.slice(start, start + modalRoot.pageSize)
    }

    function syncFromController(): void { PluginController.refreshPlugins() }

    function applyInitialNavigation(): void {
        const targetSec = modalRoot.initialSection && modalRoot.initialSection.length > 0
            ? modalRoot.initialSection : "all"
        const targetPid = modalRoot.focusPluginId ? modalRoot.focusPluginId.trim() : ""
        if (targetSec !== "all" || targetPid.length > 0) {
            modalRoot.activeSection = targetSec
            modalRoot.activeCategory = "all"
            modalRoot.searchQuery = targetPid
            if (searchInput.text !== targetPid) searchInput.text = targetPid
        } else {
            modalRoot.searchQuery = ""
            if (searchInput.text !== "") searchInput.text = ""
        }
        resetPage()
        if (modalRoot.isStoreView) PluginStoreController.ensureCatalogLoaded()
    }

    function openStoreForPlugin(pluginId: string): void {
        const pid = pluginId ? pluginId.trim() : ""
        modalRoot.activeSection = "store"
        modalRoot.activeCategory = "all"
        modalRoot.searchQuery = pid
        if (searchInput.text !== pid) searchInput.text = pid
        resetPage()
        PluginStoreController.ensureCatalogLoaded()
    }

    function clearPendingPreview(): void {
        modalRoot.hasPendingPreview = false
        modalRoot.pendingImportPreview = null
    }

    function resetPage(): void {
        modalRoot.currentPage = 0
        cardsFlick.contentY = 0
    }

    function setCardDetailsExpanded(pid: string, on: bool): void {
        if (!pid || pid.length === 0) return
        const next = Object.assign({}, modalRoot.expandedDetailsMap)
        if (on) next[pid] = true
        else delete next[pid]
        modalRoot.expandedDetailsMap = next
    }

    function setStoreCardDetailsExpanded(pid: string, on: bool): void {
        if (!pid || pid.length === 0) return
        const next = Object.assign({}, modalRoot.expandedStoreDetailsMap)
        if (on) next[pid] = true
        else delete next[pid]
        modalRoot.expandedStoreDetailsMap = next
    }

    function setCardSettingsExpanded(pid: string, on: bool): void {
        if (!pid || pid.length === 0) return
        const next = Object.assign({}, modalRoot.expandedSettingsMap)
        if (on) next[pid] = true
        else delete next[pid]
        modalRoot.expandedSettingsMap = next
    }

    function setCardDraftSettings(pid: string, draft: var): void {
        if (!pid || pid.length === 0) return
        const next = Object.assign({}, modalRoot.draftSettingsByPlugin)
        if (draft) next[pid] = Object.assign({}, draft)
        else delete next[pid]
        modalRoot.draftSettingsByPlugin = next
    }

    Component.onCompleted: {
        if (open) {
            applyInitialNavigation()
            syncFromController()
        }
    }
    onOpenChanged: {
        clearPendingPreview()
        navGroup.resetHover()
        actGroup.resetHover()
        if (open) {
            applyInitialNavigation()
            syncFromController()
        } else {
            modalRoot.expandedDetailsMap = ({})
            modalRoot.expandedStoreDetailsMap = ({})
            modalRoot.expandedSettingsMap = ({})
            modalRoot.draftSettingsByPlugin = ({})
        }
    }
    onActiveSectionChanged: {
        resetPage()
        if (modalRoot.open && modalRoot.isStoreView) {
            PluginStoreController.ensureCatalogLoaded()
        }
    }
    onActiveCategoryChanged: resetPage()
    onSearchQueryChanged: resetPage()
    onViewModeChanged: resetPage()

    Connections {
        target: PluginController
        function onPluginInspectCompleted(ok: bool, preview: var, error: string): void {
            if (ok) {
                if (modalRoot.isStoreView) modalRoot.activeSection = "all"
                modalRoot.pendingImportPreview = preview
                modalRoot.hasPendingPreview = true
                cardsFlick.contentY = 0
            } else {
                modalRoot.clearPendingPreview()
            }
        }
        function onPluginImportCompleted(ok: bool, report: var, error: string): void {
            if (ok) modalRoot.clearPendingPreview()
        }
    }

    FileDialog {
        id: pluginArchivePicker
        title: "选择 MiaoPic 插件包或 manifest.json"
        nameFilters: ["MiaoPic 插件包 (*.mplugin *.zip manifest.json)", "所有文件 (*)"]
        onAccepted: {
            const p = PluginController.urlToLocalPath(selectedFile)
            if (p.length > 0) PluginController.inspectPluginSource(p)
        }
    }

    FolderDialog {
        id: pluginFolderPicker
        title: "选择包含 manifest.json 的插件文件夹"
        onAccepted: {
            const p = PluginController.urlToLocalPath(selectedFolder)
            if (p.length > 0) PluginController.inspectPluginSource(p)
        }
    }

    // ═══════════════════════ 左侧导航栏内容 ═══════════════════════
    sidebarContent: [
        // 主视图分组
        MSlidingNavGroup {
            id: navGroup
            Layout.fillWidth: true
            Layout.margins: 10
            selectable: true
            activeId: modalRoot.activeSection
            items: [
                { id: "all",     icon: "puzzle",  label: "全部插件",  count: modalRoot.allItems.length },
                { id: "enabled", icon: "check",   label: "已启用",    count: modalRoot.enabledCount },
                { id: "sidecar", icon: "package", label: "功能扩展",  count: modalRoot.sidecarPlugins.length },
                { id: "l3",      icon: "cpu",     label: "格式编解码", count: modalRoot.l3Codecs.length },
                { id: "store",   icon: "globe",   label: "插件商店",  count: PluginStoreController.totalCount, dot: PluginStoreController.updateCount > 0 }
            ]
            onTriggered: (secId) => {
                modalRoot.activeSection = secId
                modalRoot.activeCategory = "all"
            }
        },

        Rectangle {
            Layout.fillWidth: true
            Layout.leftMargin: 14
            Layout.rightMargin: 14
            implicitHeight: 1
            color: Theme.borderSubtle
        },

        // 导入与目录快捷操作区
        MSlidingNavGroup {
            id: actGroup
            Layout.fillWidth: true
            Layout.margins: 10
            selectable: false
            items: [
                { id: "pkg",     icon: "import",      label: PluginController.importing ? "导入中..." : "导入插件包", disabled: PluginController.importing },
                { id: "dir",     icon: "folder-open", label: "导入插件目录", disabled: PluginController.importing },
                { id: "userDir", icon: "external",    label: "打开插件目录", chevron: true },
                { id: "l3Dir",   icon: "folder",      label: "打开编解码目录", chevron: true }
            ]
            onTriggered: (actId) => {
                if (actId === "pkg") pluginArchivePicker.open()
                else if (actId === "dir") pluginFolderPicker.open()
                else if (actId === "userDir") PluginController.openUserPluginsDir()
                else if (actId === "l3Dir") PluginController.openL3CodecsDir()
            }
        },

        Item { Layout.fillHeight: true },

        // 左下状态提示（极简顶分割线 + 纯文字，消除多余方框）
        Rectangle {
            Layout.fillWidth: true
            Layout.leftMargin: 12
            Layout.rightMargin: 12
            implicitHeight: 1
            color: Theme.borderSubtle
        },

        MText {
            Layout.fillWidth: true
            Layout.leftMargin: 14
            Layout.rightMargin: 14
            Layout.topMargin: 10
            Layout.bottomMargin: 12
            text: "支持拖入 .mplugin / .zip"
            color: Theme.textMuted
            fontSize: Theme.fontSizeXs
            wrap: true
        }
    ]

    // ═══════════════════════ 右侧主内容区 ═══════════════════════
    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // 1. 顶部搜索框 + 网格/列表切换 + 刷新/关闭（54px 与左侧栏顶栏严格对齐）
        Item {
            Layout.fillWidth: true
            implicitHeight: 54

            // 深色模式搜索框聚焦时的柔和主题强调色底光
            Rectangle {
                visible: Theme.isDark && searchInput.inputFocused
                anchors { bottom: parent.bottom; horizontalCenter: searchWrap.horizontalCenter }
                width: Math.min(220, searchWrap.width * 0.7)
                height: 2
                radius: 1
                gradient: Gradient {
                    orientation: Gradient.Horizontal
                    GradientStop { position: 0.0; color: "transparent" }
                    GradientStop { position: 0.5; color: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.67) }
                    GradientStop { position: 1.0; color: "transparent" }
                }
            }

            RowLayout {
                anchors { fill: parent; leftMargin: 16; rightMargin: 14 }
                spacing: 10

                Item {
                    id: searchWrap
                    Layout.fillWidth: true
                    implicitHeight: 32

                    MTextField {
                        id: searchInput
                        anchors.fill: parent
                        fieldHeight: 32
                        radius: 16
                        leadingIconName: "search"
                        clearable: true
                        placeholder: modalRoot.isStoreView ? "搜索商店插件…" : "搜索插件…"
                        bgColor: Theme.bgInput
                        focusBgColor: Theme.bgInputFocus
                        borderColor: Theme.borderSubtle
                        focusBorderColor: Theme.accent
                        onEdited: (txt) => modalRoot.searchQuery = txt
                        onCleared: modalRoot.searchQuery = ""
                        onEscapePressed: {
                            if (modalRoot.searchQuery.length > 0) {
                                searchInput.text = ""
                                modalRoot.searchQuery = ""
                            } else {
                                modalRoot.closed()
                            }
                        }
                    }
                }

                // 网格 / 列表双态分段切换器（柔和无边框轨道）
                Rectangle {
                    implicitWidth: 64
                    implicitHeight: 32
                    radius: 8
                    antialiasing: true
                    color: Theme.bgChip
                    border.width: 0

                    RowLayout {
                        anchors { fill: parent; margins: 3 }
                        spacing: 2

                        Repeater {
                            model: [
                                { mode: "grid", icon: "all",  tip: "网格视图" },
                                { mode: "list", icon: "list", tip: "列表视图" }
                            ]
                            delegate: Rectangle {
                                id: vmBtn
                                required property var modelData
                                readonly property bool isCurrent: modalRoot.viewMode === String(vmBtn.modelData.mode)

                                Layout.fillWidth: true
                                Layout.fillHeight: true
                                radius: 5
                                color: vmBtn.isCurrent
                                    ? (Theme.isDark ? "#28FFFFFF" : "#FFFFFF")
                                    : (vmMouse.containsMouse ? Theme.bgHover : "transparent")
                                border.width: (vmBtn.isCurrent && !Theme.isDark) ? 1 : 0
                                border.color: Theme.borderSubtle

                                MIcon {
                                    anchors.centerIn: parent
                                    name: String(vmBtn.modelData.icon)
                                    size: 14
                                    color: vmBtn.isCurrent ? Theme.textPrimary : Theme.textSecondary
                                }
                                MouseArea {
                                    id: vmMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: modalRoot.viewMode = String(vmBtn.modelData.mode)
                                }
                            }
                        }
                    }
                }

                MIconButton {
                    iconName: "refresh"
                    tooltipText: modalRoot.isStoreView ? "刷新插件商店" : "刷新"
                    buttonSize: 30
                    iconSize: 15
                    circular: true
                    enabled: modalRoot.isStoreView ? !PluginStoreController.loading : true
                    onClicked: modalRoot.isStoreView
                        ? PluginStoreController.refreshCatalog(true)
                        : PluginController.refreshPlugins()
                }

                MIconButton {
                    iconName: "close"
                    tooltipText: "关闭 (Esc)"
                    buttonSize: 30
                    iconSize: 15
                    circular: true
                    onClicked: modalRoot.closed()
                }
            }
        }

        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

        // 2. 分类胶囊筛选条
        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: 20
            Layout.rightMargin: 20
            Layout.topMargin: 14
            Layout.bottomMargin: 10
            spacing: 8

            Repeater {
                model: modalRoot.isStoreView
                    ? [
                        { id: "all",           label: "全部" },
                        { id: "official",      label: "官方精选" },
                        { id: "import-export", label: "导入迁移" },
                        { id: "meta",          label: "元信息 / AI" },
                        { id: "updates",       label: PluginStoreController.updateCount > 0
                            ? ("可更新 (" + PluginStoreController.updateCount + ")")
                            : "可更新" }
                    ]
                    : [
                        { id: "all",        label: "全部" },
                        { id: "official",   label: "官方内置" },
                        { id: "thirdparty", label: "第三方" },
                        { id: "meta",       label: "元信息 / AI" },
                        { id: "l3",         label: "格式编解码" }
                    ]
                delegate: Rectangle {
                    id: catPill
                    required property var modelData
                    readonly property bool active: modalRoot.activeCategory === String(catPill.modelData.id)

                    implicitWidth: catTxt.implicitWidth + 22
                    implicitHeight: 28
                    radius: 14
                    color: {
                        if (catPill.active) return Theme.accentSoft
                        if (catMouse.containsMouse) return Theme.bgHover
                        return "transparent"
                    }
                    border.width: 0
                    Behavior on color { ColorAnimation { duration: Theme.animFast } }

                    MText {
                        id: catTxt
                        anchors.centerIn: parent
                        text: String(catPill.modelData.label)
                        color: catPill.active ? Theme.accentText : Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        fontWeight: catPill.active ? Theme.weightEmphasis : Theme.weightRegular
                    }

                    MouseArea {
                        id: catMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: modalRoot.activeCategory = String(catPill.modelData.id)
                    }
                }
            }

            Item { Layout.fillWidth: true }

            MPill {
                visible: !modalRoot.isStoreView && modalRoot.l3Rejected.length > 0
                label: "已拦截 " + modalRoot.l3Rejected.length + " 个不合规库"
            }

            Rectangle {
                visible: modalRoot.isStoreView
                implicitWidth: repoRow.implicitWidth + 16
                implicitHeight: 24
                radius: 12
                color: repoMouse.containsMouse ? Theme.bgHover : Theme.bgChip

                RowLayout {
                    id: repoRow
                    anchors.centerIn: parent
                    spacing: 5
                    MIcon { name: "globe"; size: 12; color: Theme.textMuted }
                    MText {
                        text: PluginStoreController.repoSlug
                        color: Theme.textSecondary
                        fontSize: Theme.fontSize2xs
                        fontFamily: Theme.fontMono
                    }
                    MIcon { name: "external"; size: 11; color: Theme.textMuted }
                }

                MouseArea {
                    id: repoMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: PluginStoreController.openStoreRepo()
                }
            }
        }

        // 3. 主滚动卡片视口
        Flickable {
            id: cardsFlick
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.leftMargin: 20
            Layout.rightMargin: 14
            contentWidth: Math.max(0, width - 8)
            contentHeight: cardsWrap.implicitHeight + 16
            clip: true
            boundsBehavior: Flickable.StopAtBounds
            ScrollBar.vertical: MScrollBar { id: cardsScrollBar }

            ColumnLayout {
                id: cardsWrap
                width: cardsFlick.contentWidth
                spacing: 12

                PluginImportPreviewCard {
                    visible: !modalRoot.isStoreView && modalRoot.hasPendingPreview
                    previewData: modalRoot.pendingImportPreview ? modalRoot.pendingImportPreview : ({})
                    busy: PluginController.importing
                    onConfirmImport: (srcPath, overwrite) => PluginController.importPlugin(srcPath, overwrite)
                    onCancelled: modalRoot.clearPendingPreview()
                }

                // ══════════════ 插件商店：离线缓存提示条 ══════════════
                Rectangle {
                    Layout.fillWidth: true
                    visible: modalRoot.isStoreView && PluginStoreController.staleWarning.length > 0
                    implicitHeight: staleRow.implicitHeight + 14
                    radius: Theme.radiusSm
                    color: Theme.statusBusySoft
                    border.width: 1
                    border.color: Theme.statusBusyRing

                    RowLayout {
                        id: staleRow
                        anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 10 }
                        spacing: 8
                        MIcon { name: "info"; size: 14; color: Theme.statusBusy }
                        MText {
                            Layout.fillWidth: true
                            text: PluginStoreController.staleWarning
                            color: Theme.textPrimary
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }
                        MButton {
                            text: "重试"
                            compact: true
                            variant: "ghost"
                            enabled: !PluginStoreController.loading
                            onClicked: PluginStoreController.refreshCatalog(true)
                        }
                    }
                }

                // ══════════════ 插件商店：列表视图 ══════════════
                ColumnLayout {
                    Layout.fillWidth: true
                    visible: modalRoot.isStoreView && modalRoot.viewMode === "list" && modalRoot.pagedStoreItems.length > 0
                    spacing: 12

                    Repeater {
                        model: (modalRoot.isStoreView && modalRoot.viewMode === "list") ? modalRoot.pagedStoreItems : []
                        delegate: PluginStoreCardItem {
                            id: storeListCard
                            required property var modelData
                            readonly property string cardPid: String(storeListCard.modelData.id || "")
                            storeData: storeListCard.modelData
                            compactGrid: false
                            managedState: true
                            detailsExpanded: Boolean(modalRoot.expandedStoreDetailsMap[storeListCard.cardPid])
                            onDetailsToggled: (pid, on) => modalRoot.setStoreCardDetailsExpanded(pid, on)
                        }
                    }
                }

                // ══════════════ 插件商店：2 列网格视图 ══════════════
                GridLayout {
                    Layout.fillWidth: true
                    visible: modalRoot.isStoreView && modalRoot.viewMode === "grid" && modalRoot.pagedStoreItems.length > 0
                    columns: 2
                    columnSpacing: 12
                    rowSpacing: 12

                    Repeater {
                        model: (modalRoot.isStoreView && modalRoot.viewMode === "grid") ? modalRoot.pagedStoreItems : []
                        delegate: PluginStoreCardItem {
                            id: storeGridCard
                            required property var modelData
                            readonly property string cardPid: String(storeGridCard.modelData.id || "")
                            storeData: storeGridCard.modelData
                            compactGrid: true
                            managedState: true
                            detailsExpanded: Boolean(modalRoot.expandedStoreDetailsMap[storeGridCard.cardPid])
                            onDetailsToggled: (pid, on) => modalRoot.setStoreCardDetailsExpanded(pid, on)
                        }
                    }
                }

                // ══════════════ 插件商店：加载 / 错误 / 空状态 ══════════════
                Item {
                    Layout.fillWidth: true
                    visible: modalRoot.isStoreView && modalRoot.pagedStoreItems.length === 0
                    implicitHeight: storeStateCol.implicitHeight + 64

                    ColumnLayout {
                        id: storeStateCol
                        anchors.centerIn: parent
                        width: Math.min(parent.width - 32, 400)
                        spacing: 8

                        MIcon {
                            Layout.alignment: Qt.AlignHCenter
                            name: PluginStoreController.loading
                                ? "refresh"
                                : (PluginStoreController.errorMessage.length > 0 ? "info" : "globe")
                            size: 28
                            color: PluginStoreController.errorMessage.length > 0 ? Theme.statusBusy : Theme.textMuted
                        }
                        MText {
                            Layout.alignment: Qt.AlignHCenter
                            Layout.fillWidth: true
                            horizontalAlignment: Qt.AlignHCenter
                            text: {
                                if (PluginStoreController.loading) return "正在加载插件商店…"
                                if (PluginStoreController.errorMessage.length > 0) return "无法加载插件商店"
                                if (modalRoot.searchQuery.trim().length > 0 || modalRoot.activeCategory !== "all") return "未找到匹配的插件"
                                return "插件商店暂无可用插件"
                            }
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeMd
                            fontWeight: Theme.weightEmphasis
                        }
                        MText {
                            Layout.alignment: Qt.AlignHCenter
                            Layout.fillWidth: true
                            horizontalAlignment: Qt.AlignHCenter
                            text: {
                                if (PluginStoreController.loading) return "正在获取可用插件列表，请稍候"
                                if (PluginStoreController.errorMessage.length > 0) return PluginStoreController.errorMessage
                                if (modalRoot.searchQuery.trim().length > 0 || modalRoot.activeCategory !== "all") return "可清空搜索词或切换分类查看其他插件"
                                return "所有插件均来自官方商店并自动校验安全性"
                            }
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }
                        RowLayout {
                            Layout.alignment: Qt.AlignHCenter
                            Layout.topMargin: 4
                            spacing: 8
                            visible: !PluginStoreController.loading

                            MButton {
                                visible: modalRoot.searchQuery.trim().length > 0 || modalRoot.activeCategory !== "all"
                                text: "查看全部"
                                compact: true
                                onClicked: {
                                    modalRoot.activeCategory = "all"
                                    modalRoot.searchQuery = ""
                                    searchInput.text = ""
                                }
                            }
                            MButton {
                                text: "刷新商店"
                                compact: true
                                variant: "primary"
                                onClicked: PluginStoreController.refreshCatalog(true)
                            }
                            MButton {
                                text: "打开仓库"
                                compact: true
                                variant: "ghost"
                                onClicked: PluginStoreController.openStoreRepo()
                            }
                        }
                    }
                }

                // 列表视图（本地插件）
                ColumnLayout {
                    Layout.fillWidth: true
                    visible: !modalRoot.isStoreView && modalRoot.viewMode === "list" && modalRoot.pagedItems.length > 0
                    spacing: 12

                    Repeater {
                        model: (!modalRoot.isStoreView && modalRoot.viewMode === "list") ? modalRoot.pagedItems : []
                        delegate: PluginCardItem {
                            id: listCard
                            required property var modelData
                            readonly property string cardPid: String(listCard.modelData.id || listCard.modelData.name || "")
                            pluginData: listCard.modelData
                            selectedAssetIds: modalRoot.selectedAssetIds
                            compactGrid: false
                            managedState: true
                            detailsExpanded: Boolean(modalRoot.expandedDetailsMap[listCard.cardPid])
                            settingsExpanded: Boolean(modalRoot.expandedSettingsMap[listCard.cardPid])
                            initialDraftSettings: modalRoot.draftSettingsByPlugin[listCard.cardPid] || null
                            onDetailsToggled: (pid, on) => modalRoot.setCardDetailsExpanded(pid, on)
                            onSettingsToggled: (pid, on) => modalRoot.setCardSettingsExpanded(pid, on)
                            onDraftSettingsEdited: (pid, draft) => modalRoot.setCardDraftSettings(pid, draft)
                            onDraftSettingsSaved: (pid) => modalRoot.setCardDraftSettings(pid, null)
                        }
                    }
                }

                // 2 列网格视图（本地插件）
                GridLayout {
                    Layout.fillWidth: true
                    visible: !modalRoot.isStoreView && modalRoot.viewMode === "grid" && modalRoot.pagedItems.length > 0
                    columns: 2
                    columnSpacing: 12
                    rowSpacing: 12

                    Repeater {
                        model: (!modalRoot.isStoreView && modalRoot.viewMode === "grid") ? modalRoot.pagedItems : []
                        delegate: PluginCardItem {
                            id: gridCard
                            required property var modelData
                            readonly property string cardPid: String(gridCard.modelData.id || gridCard.modelData.name || "")
                            pluginData: gridCard.modelData
                            selectedAssetIds: modalRoot.selectedAssetIds
                            compactGrid: true
                            managedState: true
                            detailsExpanded: Boolean(modalRoot.expandedDetailsMap[gridCard.cardPid])
                            settingsExpanded: Boolean(modalRoot.expandedSettingsMap[gridCard.cardPid])
                            initialDraftSettings: modalRoot.draftSettingsByPlugin[gridCard.cardPid] || null
                            onDetailsToggled: (pid, on) => modalRoot.setCardDetailsExpanded(pid, on)
                            onSettingsToggled: (pid, on) => modalRoot.setCardSettingsExpanded(pid, on)
                            onDraftSettingsEdited: (pid, draft) => modalRoot.setCardDraftSettings(pid, draft)
                            onDraftSettingsSaved: (pid) => modalRoot.setCardDraftSettings(pid, null)
                        }
                    }
                }

                // 空状态引导（无框居中排版）
                Item {
                    Layout.fillWidth: true
                    visible: !modalRoot.isStoreView && modalRoot.pagedItems.length === 0 && !modalRoot.hasPendingPreview
                    implicitHeight: emptyCol.implicitHeight + 64

                    ColumnLayout {
                        id: emptyCol
                        anchors.centerIn: parent
                        width: Math.min(parent.width - 32, 360)
                        spacing: 8

                        MIcon {
                            Layout.alignment: Qt.AlignHCenter
                            name: modalRoot.activeSection === "l3" || modalRoot.activeCategory === "l3" ? "cpu" : "puzzle"
                            size: 28
                            color: Theme.textMuted
                        }
                        MText {
                            Layout.alignment: Qt.AlignHCenter
                            Layout.fillWidth: true
                            horizontalAlignment: Qt.AlignHCenter
                            text: modalRoot.searchQuery.trim().length > 0
                                ? "未找到匹配的插件"
                                : (modalRoot.activeSection === "l3" || modalRoot.activeCategory === "l3"
                                    ? "暂无格式编解码插件"
                                    : "暂无插件")
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeMd
                            fontWeight: Theme.weightEmphasis
                        }
                        MText {
                            Layout.alignment: Qt.AlignHCenter
                            Layout.fillWidth: true
                            horizontalAlignment: Qt.AlignHCenter
                            text: (modalRoot.activeSection === "l3" || modalRoot.activeCategory === "l3")
                                ? "可将编解码插件 (.dll) 放入 codecs-l3 目录"
                                : "导入 .mplugin / .zip 或直接拖入插件目录"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }
                        RowLayout {
                            Layout.alignment: Qt.AlignHCenter
                            Layout.topMargin: 4
                            spacing: 8
                            MButton {
                                visible: modalRoot.searchQuery.trim().length > 0 || modalRoot.activeCategory !== "all" || modalRoot.activeSection !== "all"
                                text: "查看全部"
                                compact: true
                                onClicked: {
                                    modalRoot.activeSection = "all"
                                    modalRoot.activeCategory = "all"
                                    modalRoot.searchQuery = ""
                                    searchInput.text = ""
                                }
                            }
                            MButton {
                                visible: modalRoot.activeSection === "l3" || modalRoot.activeCategory === "l3"
                                text: "打开编解码目录"
                                compact: true
                                variant: "primary"
                                onClicked: PluginController.openL3CodecsDir()
                            }
                            MButton {
                                visible: modalRoot.activeSection !== "l3" && modalRoot.activeCategory !== "l3"
                                text: "导入插件包"
                                compact: true
                                variant: "primary"
                                onClicked: pluginArchivePicker.open()
                            }
                        }
                    }
                }
            }
        }

        // 4. 底部分页与统计栏
        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

        Item {
            Layout.fillWidth: true
            implicitHeight: 44

            MText {
                anchors { left: parent.left; leftMargin: 16; verticalCenter: parent.verticalCenter }
                text: {
                    const base = modalRoot.activeFilteredCount + " 项"
                    if (!modalRoot.isStoreView) return base
                    if (PluginStoreController.loading && modalRoot.activeFilteredCount > 0) return base + " · 正在刷新…"
                    if (PluginStoreController.fromCache && modalRoot.activeFilteredCount > 0) return base + " · 本地缓存"
                    return base
                }
                color: Theme.textMuted
                fontFamily: Theme.fontMono
                fontSize: Theme.fontSizeXs
            }

            // 居中分页器（< • • • >）
            RowLayout {
                anchors.centerIn: parent
                spacing: 8

                MIconButton {
                    iconName: "arrow-left"
                    buttonSize: 26
                    iconSize: 14
                    enabled: modalRoot.safePage > 0
                    tooltipText: "上一页"
                    onClicked: { modalRoot.currentPage = Math.max(0, modalRoot.safePage - 1); cardsFlick.contentY = 0 }
                }

                Row {
                    spacing: 6
                    Repeater {
                        model: modalRoot.totalPages
                        delegate: Rectangle {
                            id: pageDot
                            required property int index
                            readonly property bool isCur: pageDot.index === modalRoot.safePage
                            width: pageDot.isCur ? 14 : 6
                            height: 6
                            radius: 3
                            color: pageDot.isCur
                                ? Theme.accent
                                : (Theme.isDark ? "#3B4254" : "#CBD5E1")
                            Behavior on width { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                            MouseArea {
                                anchors.fill: parent
                                anchors.margins: -4
                                cursorShape: Qt.PointingHandCursor
                                onClicked: { modalRoot.currentPage = pageDot.index; cardsFlick.contentY = 0 }
                            }
                        }
                    }
                }

                MIconButton {
                    iconName: "arrow-right"
                    buttonSize: 26
                    iconSize: 14
                    enabled: modalRoot.safePage < modalRoot.totalPages - 1
                    tooltipText: "下一页"
                    onClicked: { modalRoot.currentPage = Math.min(modalRoot.totalPages - 1, modalRoot.safePage + 1); cardsFlick.contentY = 0 }
                }
            }
        }
    }

    // 全局拖入导入遮罩
    frameOverlay: Item {
        anchors.fill: parent

        DropArea {
            id: pluginDropArea
            anchors.fill: parent
            keys: ["text/uri-list"]
            onEntered: (drag) => {
                if (TransferController.externalDragActive
                    || drag.formats.indexOf("application/x-miaopic-asset-ids") >= 0) {
                    drag.accepted = false
                    return
                }
                if (drag.hasUrls) drag.acceptProposedAction()
                else drag.accepted = false
            }
            onDropped: (drop) => {
                if (TransferController.externalDragActive
                    || drop.formats.indexOf("application/x-miaopic-asset-ids") >= 0) {
                    drop.accepted = false
                    return
                }
                if (drop.hasUrls && drop.urls.length > 0) {
                    const p = PluginController.urlToLocalPath(drop.urls[0])
                    if (p.length > 0) PluginController.inspectPluginSource(p)
                }
            }
        }

        Rectangle {
            anchors.fill: parent
            visible: pluginDropArea.containsDrag
            radius: Theme.radiusInspector - 1
            antialiasing: true
            color: Theme.isDark ? "#CC121216" : "#E6F4F4F7"
            border.width: 2
            border.color: Theme.accent

            ColumnLayout {
                anchors.centerIn: parent
                spacing: 8
                MIcon { Layout.alignment: Qt.AlignHCenter; name: "import"; size: 30; color: Theme.accentText }
                MText {
                    Layout.alignment: Qt.AlignHCenter
                    text: "松手导入插件"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeLg
                    fontWeight: Theme.weightEmphasis
                }
                MText {
                    Layout.alignment: Qt.AlignHCenter
                    text: "支持 .mplugin / .zip 或插件目录"
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                }
            }
        }
    }
}
