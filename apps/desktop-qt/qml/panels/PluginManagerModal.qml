pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

/// MiaoPic v3 插件管理器（参考双主题分栏设计：左侧导航与导入快捷栏 + 右侧搜索/视图切换/分类胶囊/卡片列表与分页）。
Item {
    id: modalRoot

    property bool open: false
    property Item backdropSource: null
    property var selectedAssetIds: []
    property var pendingImportPreview: null
    property bool hasPendingPreview: false

    property string activeSection: "all"      // "all" | "enabled" | "sidecar" | "l3"
    property string activeCategory: "all"     // "all" | "official" | "thirdparty" | "meta" | "l3"
    property string searchQuery: ""
    property string viewMode: "list"          // "list" | "grid"
    property int currentPage: 0
    readonly property int pageSize: viewMode === "grid" ? 6 : 5

    signal closed()

    anchors.fill: parent
    visible: modalRoot.open
    z: 80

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
            p._accentIndex = i
            list.push(p)
        }
        for (let j = 0; j < modalRoot.l3Codecs.length; ++j) {
            const c = Object.assign({}, modalRoot.l3Codecs[j])
            c.isL3 = true
            c.id = "l3." + String(c.name || j)
            c.enabled = true
            c.entryResolved = true
            c._accentIndex = modalRoot.sidecarPlugins.length + j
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

    readonly property int totalPages: Math.max(1, Math.ceil(modalRoot.filteredItems.length / modalRoot.pageSize))
    readonly property int safePage: Math.max(0, Math.min(modalRoot.currentPage, modalRoot.totalPages - 1))
    readonly property var pagedItems: {
        const start = modalRoot.safePage * modalRoot.pageSize
        return modalRoot.filteredItems.slice(start, start + modalRoot.pageSize)
    }

    function syncFromController(): void {
        PluginController.refreshPlugins()
    }

    function clearPendingPreview(): void {
        modalRoot.hasPendingPreview = false
        modalRoot.pendingImportPreview = null
    }

    function resetPage(): void {
        modalRoot.currentPage = 0
        cardsFlick.contentY = 0
    }

    Component.onCompleted: if (open) syncFromController()
    onOpenChanged: {
        clearPendingPreview()
        navGroup.hoveredIdx = -1
        actGroup.hoveredIdx = -1
        if (open) {
            searchQuery = ""
            if (searchInput.text !== "") searchInput.text = ""
            resetPage()
            syncFromController()
        }
    }
    onActiveSectionChanged: resetPage()
    onActiveCategoryChanged: resetPage()
    onSearchQueryChanged: resetPage()
    onViewModeChanged: resetPage()

    Connections {
        target: PluginController
        function onPluginInspectCompleted(ok: bool, preview: var, error: string): void {
            if (ok) {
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

    // 背景半透明遮罩（点击关闭）
    Rectangle {
        anchors.fill: parent
        color: Theme.overlayScrim
        MouseArea {
            anchors.fill: parent
            hoverEnabled: true
            onClicked: modalRoot.closed()
            onWheel: (wheel) => { wheel.accepted = true }
        }
    }

    // 居中分栏主窗口
    Item {
        id: shellFrame
        anchors.centerIn: parent
        width: Math.min(820, parent.width - 48)
        height: Math.min(584, parent.height - 56)

        GlassSurface {
            id: modalGlass
            anchors.fill: parent
            backdropSource: modalRoot.backdropSource
            enableBackdropBlur: modalRoot.backdropSource !== null
            liveBackdrop: true
            tintColor: modalRoot.backdropSource !== null
                ? (Theme.isDark ? "#AD121216" : "#C4F4F4F7")
                : (Theme.isDark ? "#F0121216" : "#F5F4F4F7")
            borderColor: Theme.borderHud
            cornerRadius: Theme.radiusInspector
            enableShadow: true
            enableHighlight: true
        }

        // 拦截点击、悬停与滚轮事件，防止穿透至底层画廊/白板
        MouseArea {
            anchors.fill: parent
            hoverEnabled: true
            onWheel: (wheel) => { wheel.accepted = true }
        }

        // 内层圆角内容容器（内缩 1px，严格位于 GlassSurface 连续圆角外描边内侧）
        Item {
            anchors.fill: parent
            anchors.margins: 1

            RowLayout {
                anchors.fill: parent
                spacing: 0

                // ═══════════════════════ 左侧导航栏 ═══════════════════════
                Rectangle {
                    Layout.fillHeight: true
                    Layout.preferredWidth: 196
                    topLeftRadius: Theme.radiusInspector - 1
                    bottomLeftRadius: Theme.radiusInspector - 1
                    topRightRadius: 0
                    bottomRightRadius: 0
                    antialiasing: true
                    color: Theme.isDark ? "#2B0C0C0E" : "#33E6E6EA"
                    Behavior on color { ColorAnimation { duration: Theme.animNormal } }

                    ColumnLayout {
                        anchors.fill: parent
                        spacing: 0

                        // 左上标题区（与右侧搜索顶栏等高 52px 对齐）
                        Item {
                            Layout.fillWidth: true
                            implicitHeight: 52

                            RowLayout {
                                anchors { fill: parent; leftMargin: 16; rightMargin: 12 }
                                spacing: 8

                                Rectangle {
                                    implicitWidth: 26
                                    implicitHeight: 26
                                    radius: 7
                                    color: Theme.accentSoft
                                    border.width: 1
                                    border.color: Theme.accentRing
                                    MIcon {
                                        anchors.centerIn: parent
                                        name: "puzzle"
                                        size: 14
                                        color: Theme.accentText
                                    }
                                }

                                MText {
                                    Layout.fillWidth: true
                                    text: "插件管理"
                                    color: Theme.textPrimary
                                    fontSize: Theme.fontSizeMd
                                    fontWeight: Theme.weightEmphasis
                                    elideRight: true
                                }
                            }
                        }

                        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                        // 主视图分组（单滑块磨砂悬浮胶囊，消除划过间隙时的闪烁感）
                        Item {
                            id: navGroup
                            Layout.fillWidth: true
                            Layout.margins: 10
                            implicitHeight: navCol.implicitHeight

                            readonly property var navModel: [
                                { id: "all",     icon: "puzzle",  label: "全部插件", count: modalRoot.allItems.length },
                                { id: "enabled", icon: "check",   label: "已启用",   count: modalRoot.enabledCount },
                                { id: "sidecar", icon: "package", label: "扩展插件", count: modalRoot.sidecarPlugins.length },
                                { id: "l3",      icon: "cpu",     label: "L3 编解码", count: modalRoot.l3Codecs.length }
                            ]
                            readonly property int activeIdx: {
                                for (let i = 0; i < navGroup.navModel.length; ++i) {
                                    if (navGroup.navModel[i].id === modalRoot.activeSection) return i
                                }
                                return 0
                            }
                            property int hoveredIdx: -1
                            property int pillIdx: 0
                            property bool pillAnimateY: false

                            function enterRow(idx: int): void {
                                navLeaveTimer.stop()
                                navGroup.pillAnimateY = (navGroup.hoveredIdx >= 0 && navGroup.hoveredIdx !== idx)
                                navGroup.pillIdx = idx
                                navGroup.hoveredIdx = idx
                            }
                            function exitRow(idx: int): void {
                                if (navGroup.hoveredIdx === idx) navLeaveTimer.restart()
                            }

                            Timer {
                                id: navLeaveTimer
                                interval: 45
                                onTriggered: navGroup.hoveredIdx = -1
                            }

                            // 共享滑动悬浮胶囊（低对比度通透玻璃层，跨行平滑跟随不闪烁）
                            Rectangle {
                                width: parent.width
                                height: 34
                                radius: 8
                                y: navGroup.pillIdx * 37
                                opacity: (navGroup.hoveredIdx >= 0 && navGroup.hoveredIdx !== navGroup.activeIdx) ? 1.0 : 0.0
                                color: Theme.isDark ? "#12FFFFFF" : "#100F172A"
                                border.width: 1
                                border.color: Theme.isDark ? "#17FFFFFF" : "#120F172A"
                                Behavior on y {
                                    enabled: navGroup.pillAnimateY
                                    NumberAnimation { duration: 115; easing.type: Easing.OutCubic }
                                }
                                Behavior on opacity { NumberAnimation { duration: 110; easing.type: Easing.OutQuad } }
                            }

                            ColumnLayout {
                                id: navCol
                                anchors { left: parent.left; right: parent.right; top: parent.top }
                                spacing: 3

                                Repeater {
                                    model: navGroup.navModel
                                    delegate: Rectangle {
                                        id: navRow
                                        required property var modelData
                                        required property int index
                                        readonly property bool active: modalRoot.activeSection === String(navRow.modelData.id)

                                        Layout.fillWidth: true
                                        implicitHeight: 34
                                        radius: 8
                                        color: navRow.active ? Theme.accentSoft : "transparent"
                                        border.width: navRow.active ? 1 : 0
                                        border.color: Theme.accentRing
                                        Behavior on color { ColorAnimation { duration: 140 } }

                                        // 深色模式下左侧发光指示条（跟随主题强调色）
                                        Rectangle {
                                            visible: navRow.active && Theme.isDark
                                            width: 3
                                            height: 18
                                            radius: 1.5
                                            anchors { left: parent.left; leftMargin: 2; verticalCenter: parent.verticalCenter }
                                            color: Theme.accent
                                        }

                                        RowLayout {
                                            anchors { fill: parent; leftMargin: 10; rightMargin: 10 }
                                            spacing: 9

                                            MIcon {
                                                name: String(navRow.modelData.icon)
                                                size: 15
                                                color: navRow.active ? Theme.accentText : Theme.textSecondary
                                            }
                                            MText {
                                                Layout.fillWidth: true
                                                text: String(navRow.modelData.label)
                                                color: navRow.active ? Theme.textPrimary : Theme.textBody
                                                fontSize: Theme.fontSizeSm
                                                fontWeight: navRow.active ? Theme.weightEmphasis : Theme.weightRegular
                                                elideRight: true
                                            }
                                            MText {
                                                visible: Number(navRow.modelData.count) > 0
                                                text: String(navRow.modelData.count)
                                                color: navRow.active ? Theme.accentText : Theme.textMuted
                                                fontSize: Theme.fontSizeXs
                                                fontFamily: Theme.fontMono
                                            }
                                        }

                                        MouseArea {
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onEntered: navGroup.enterRow(navRow.index)
                                            onExited: navGroup.exitRow(navRow.index)
                                            onClicked: {
                                                modalRoot.activeSection = String(navRow.modelData.id)
                                                modalRoot.activeCategory = "all"
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.leftMargin: 14
                            Layout.rightMargin: 14
                            implicitHeight: 1
                            color: Theme.borderSubtle
                        }

                        // 导入与目录快捷操作区（同款单滑块平滑悬浮）
                        Item {
                            id: actGroup
                            Layout.fillWidth: true
                            Layout.margins: 10
                            implicitHeight: actCol.implicitHeight

                            property int hoveredIdx: -1
                            property int pillIdx: 0
                            property bool pillAnimateY: false

                            function enterRow(idx: int): void {
                                actLeaveTimer.stop()
                                actGroup.pillAnimateY = (actGroup.hoveredIdx >= 0 && actGroup.hoveredIdx !== idx)
                                actGroup.pillIdx = idx
                                actGroup.hoveredIdx = idx
                            }
                            function exitRow(idx: int): void {
                                if (actGroup.hoveredIdx === idx) actLeaveTimer.restart()
                            }

                            Timer {
                                id: actLeaveTimer
                                interval: 45
                                onTriggered: actGroup.hoveredIdx = -1
                            }

                            Rectangle {
                                width: parent.width
                                height: 34
                                radius: 8
                                y: actGroup.pillIdx * 37
                                opacity: actGroup.hoveredIdx >= 0 ? 1.0 : 0.0
                                color: Theme.isDark ? "#12FFFFFF" : "#100F172A"
                                border.width: 1
                                border.color: Theme.isDark ? "#17FFFFFF" : "#120F172A"
                                Behavior on y {
                                    enabled: actGroup.pillAnimateY
                                    NumberAnimation { duration: 115; easing.type: Easing.OutCubic }
                                }
                                Behavior on opacity { NumberAnimation { duration: 110; easing.type: Easing.OutQuad } }
                            }

                            ColumnLayout {
                                id: actCol
                                anchors { left: parent.left; right: parent.right; top: parent.top }
                                spacing: 3

                                Repeater {
                                    model: [
                                        { kind: "pkg",     icon: "import",      label: PluginController.importing ? "导入中..." : "导入插件包",  chevron: false },
                                        { kind: "dir",     icon: "folder-open", label: "导入本地目录", chevron: false },
                                        { kind: "userDir", icon: "external",    label: "用户插件目录", chevron: true },
                                        { kind: "l3Dir",   icon: "folder",      label: "L3 编解码目录", chevron: true }
                                    ]
                                    delegate: Item {
                                        id: actRow
                                        required property var modelData
                                        required property int index
                                        readonly property bool disabled: (String(actRow.modelData.kind) === "pkg" || String(actRow.modelData.kind) === "dir") && PluginController.importing
                                        readonly property bool isHovered: actGroup.hoveredIdx === actRow.index

                                        Layout.fillWidth: true
                                        implicitHeight: 34
                                        opacity: actRow.disabled ? 0.5 : 1.0

                                        RowLayout {
                                            anchors { fill: parent; leftMargin: 10; rightMargin: 10 }
                                            spacing: 9

                                            MIcon {
                                                name: String(actRow.modelData.icon)
                                                size: 15
                                                color: actRow.isHovered ? Theme.textPrimary : Theme.textSecondary
                                            }
                                            MText {
                                                Layout.fillWidth: true
                                                text: String(actRow.modelData.label)
                                                color: actRow.isHovered ? Theme.textPrimary : Theme.textSecondary
                                                fontSize: Theme.fontSizeSm
                                                elideRight: true
                                            }
                                            MIcon {
                                                visible: actRow.modelData.chevron === true
                                                name: "chevron-right"
                                                size: 12
                                                color: Theme.textMuted
                                            }
                                        }

                                        MouseArea {
                                            anchors.fill: parent
                                            enabled: !actRow.disabled
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onEntered: actGroup.enterRow(actRow.index)
                                            onExited: actGroup.exitRow(actRow.index)
                                            onClicked: {
                                                const k = String(actRow.modelData.kind)
                                                if (k === "pkg") pluginArchivePicker.open()
                                                else if (k === "dir") pluginFolderPicker.open()
                                                else if (k === "userDir") PluginController.openUserPluginsDir()
                                                else if (k === "l3Dir") PluginController.openL3CodecsDir()
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        Item { Layout.fillHeight: true }

                        // 左下状态提示卡（通透圆角线框，突出磨砂玻璃背景）
                        Rectangle {
                            Layout.fillWidth: true
                            Layout.margins: 10
                            implicitHeight: footCol.implicitHeight + 14
                            radius: 8
                            antialiasing: true
                            color: "transparent"
                            border.width: 1
                            border.color: Theme.isDark ? "#24FFFFFF" : "#220F172A"

                            ColumnLayout {
                                id: footCol
                                anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 10; rightMargin: 10 }
                                spacing: 2
                                MText {
                                    text: "Sidecar + L3 隔离架构"
                                    color: Theme.textEmphasis
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: Theme.weightEmphasis
                                }
                                MText {
                                    Layout.fillWidth: true
                                    text: "支持拖入 .mplugin / .zip 或本地插件目录"
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }
                            }
                        }
                    }
                }

                // 中间 1px 竖分割线
                Rectangle {
                    Layout.fillHeight: true
                    implicitWidth: 1
                    color: Theme.borderSubtle
                }

                // ═══════════════════════ 右侧主内容区 ═══════════════════════
                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    Layout.minimumWidth: 0
                    spacing: 0

                    // 1. 顶部搜索框 + 网格/列表切换 + 刷新/关闭
                    Item {
                        Layout.fillWidth: true
                        implicitHeight: 52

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
                                    radius: 8
                                    leadingIconName: "search"
                                    clearable: true
                                    placeholder: "搜索插件名称、作者或扩展名..."
                                    bgColor: "transparent"
                                    focusBgColor: Theme.isDark ? "#14FFFFFF" : "#33FFFFFF"
                                    borderColor: Theme.isDark ? "#29FFFFFF" : "#240F172A"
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

                            // 网格 / 列表双态切换胶囊（通透线框）
                            Rectangle {
                                implicitWidth: 64
                                implicitHeight: 32
                                radius: 8
                                antialiasing: true
                                color: "transparent"
                                border.width: 1
                                border.color: Theme.isDark ? "#29FFFFFF" : "#240F172A"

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
                                                ? Theme.accentSoft
                                                : (vmMouse.containsMouse ? Theme.bgHover : "transparent")

                                            MIcon {
                                                anchors.centerIn: parent
                                                name: String(vmBtn.modelData.icon)
                                                size: 14
                                                color: vmBtn.isCurrent ? Theme.accentText : Theme.textSecondary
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
                                tooltipText: "刷新插件列表"
                                buttonSize: 30
                                iconSize: 15
                                onClicked: PluginController.refreshPlugins()
                            }

                            MIconButton {
                                iconText: "✕"
                                tooltipText: "关闭 (Esc)"
                                buttonSize: 30
                                iconSize: 15
                                onClicked: modalRoot.closed()
                            }
                        }
                    }

                    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                    // 2. 分类胶囊筛选条（对照参考图 Audio / Utility / Automation / Developer 胶囊）
                    RowLayout {
                        Layout.fillWidth: true
                        Layout.leftMargin: 16
                        Layout.rightMargin: 16
                        Layout.topMargin: 12
                        Layout.bottomMargin: 8
                        spacing: 8

                        Repeater {
                            model: [
                                { id: "all",        label: "全部" },
                                { id: "official",   label: "官方内置" },
                                { id: "thirdparty", label: "第三方扩展" },
                                { id: "meta",       label: "元信息 / AI" },
                                { id: "l3",         label: "L3 编解码" }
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
                                    if (catMouse.containsMouse) return Theme.isDark ? "#14FFFFFF" : "#140F172A"
                                    return "transparent"
                                }
                                border.width: 1
                                border.color: {
                                    if (catPill.active) return Theme.accentRing
                                    return Theme.isDark ? "#26FFFFFF" : "#220F172A"
                                }
                                Behavior on color { ColorAnimation { duration: Theme.animFast } }
                                Behavior on border.color { ColorAnimation { duration: Theme.animFast } }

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

                        // 若存在被 GPL-3.0 门禁拦截的 L3 动态库，在右侧提示
                        MPill {
                            visible: modalRoot.l3Rejected.length > 0
                            label: "已拦截 " + modalRoot.l3Rejected.length + " 个不合规库"
                        }
                    }

                    // 3. 主滚动卡片视口
                    Flickable {
                        id: cardsFlick
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        Layout.leftMargin: 16
                        Layout.rightMargin: 10
                        contentWidth: width - (cardsScrollBar.visible ? 8 : 6)
                        contentHeight: cardsWrap.implicitHeight + 12
                        clip: true
                        boundsBehavior: Flickable.StopAtBounds
                        ScrollBar.vertical: MScrollBar { id: cardsScrollBar }

                        ColumnLayout {
                            id: cardsWrap
                            width: cardsFlick.contentWidth
                            spacing: 10

                            PluginImportPreviewCard {
                                visible: modalRoot.hasPendingPreview
                                previewData: modalRoot.pendingImportPreview ? modalRoot.pendingImportPreview : ({})
                                busy: PluginController.importing
                                onConfirmImport: (srcPath, overwrite) => PluginController.importPlugin(srcPath, overwrite)
                                onCancelled: modalRoot.clearPendingPreview()
                            }

                            // 列表视图
                            ColumnLayout {
                                Layout.fillWidth: true
                                visible: modalRoot.viewMode === "list" && modalRoot.pagedItems.length > 0
                                spacing: 10

                                Repeater {
                                    model: modalRoot.viewMode === "list" ? modalRoot.pagedItems : []
                                    delegate: PluginCardItem {
                                        id: listCard
                                        required property var modelData
                                        pluginData: listCard.modelData
                                        selectedAssetIds: modalRoot.selectedAssetIds
                                        compactGrid: false
                                        accentIndex: Number(listCard.modelData._accentIndex || 0)
                                    }
                                }
                            }

                            // 2 列网格视图
                            GridLayout {
                                Layout.fillWidth: true
                                visible: modalRoot.viewMode === "grid" && modalRoot.pagedItems.length > 0
                                columns: 2
                                columnSpacing: 10
                                rowSpacing: 10

                                Repeater {
                                    model: modalRoot.viewMode === "grid" ? modalRoot.pagedItems : []
                                    delegate: PluginCardItem {
                                        id: gridCard
                                        required property var modelData
                                        pluginData: gridCard.modelData
                                        selectedAssetIds: modalRoot.selectedAssetIds
                                        compactGrid: true
                                        accentIndex: Number(gridCard.modelData._accentIndex || 0)
                                    }
                                }
                            }

                            // 空状态引导卡片（圆角线框）
                            Rectangle {
                                Layout.fillWidth: true
                                visible: modalRoot.pagedItems.length === 0 && !modalRoot.hasPendingPreview
                                implicitHeight: emptyCol.implicitHeight + 48
                                radius: 12
                                antialiasing: true
                                color: "transparent"
                                border.width: 1
                                border.color: Theme.isDark ? "#26FFFFFF" : "#220F172A"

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
                                                ? "暂未检测到 L3 原生常驻编解码插件"
                                                : "当前分类下暂无插件")
                                        color: Theme.textEmphasis
                                        fontSize: Theme.fontSizeMd
                                        fontWeight: Theme.weightEmphasis
                                    }
                                    MText {
                                        Layout.alignment: Qt.AlignHCenter
                                        Layout.fillWidth: true
                                        horizontalAlignment: Qt.AlignHCenter
                                        text: (modalRoot.activeSection === "l3" || modalRoot.activeCategory === "l3")
                                            ? "可将 GPL-3.0 兼容的 miaopic_codec_*.dll（AVIF / JXL / RAW / PDFium / TGA+DDS）放入 codecs-l3 目录"
                                            : "可从左侧导入 .mplugin / .zip 插件包，或直接拖入含 manifest.json 的本地文件夹"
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
                                            text: "打开 L3 目录"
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

                    // 4. 底部分页与统计栏（对照参考图 < • • • > 分页条）
                    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                    Item {
                        Layout.fillWidth: true
                        implicitHeight: 44

                        MText {
                            anchors { left: parent.left; leftMargin: 16; verticalCenter: parent.verticalCenter }
                            text: "共 " + modalRoot.filteredItems.length + " 项"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }

                        MText {
                            visible: parent.width >= 540
                            anchors { right: parent.right; rightMargin: 16; verticalCenter: parent.verticalCenter }
                            text: "点击卡片展开详情与操作"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }

                        // 居中分页器（< • • • >）
                        RowLayout {
                            anchors.centerIn: parent
                            spacing: 8

                            Rectangle {
                                implicitWidth: 26
                                implicitHeight: 24
                                radius: 6
                                opacity: modalRoot.safePage > 0 ? 1.0 : 0.4
                                color: prevMouse.containsMouse && modalRoot.safePage > 0
                                    ? (Theme.isDark ? "#18FFFFFF" : "#140F172A")
                                    : "transparent"
                                border.width: 1
                                border.color: Theme.isDark ? "#26FFFFFF" : "#220F172A"

                                MIcon { anchors.centerIn: parent; name: "arrow-left"; size: 12; color: Theme.textSecondary }
                                MouseArea {
                                    id: prevMouse
                                    anchors.fill: parent
                                    enabled: modalRoot.safePage > 0
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: { modalRoot.currentPage = Math.max(0, modalRoot.safePage - 1); cardsFlick.contentY = 0 }
                                }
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

                            Rectangle {
                                implicitWidth: 26
                                implicitHeight: 24
                                radius: 6
                                opacity: modalRoot.safePage < modalRoot.totalPages - 1 ? 1.0 : 0.4
                                color: nextMouse.containsMouse && modalRoot.safePage < modalRoot.totalPages - 1
                                    ? (Theme.isDark ? "#18FFFFFF" : "#140F172A")
                                    : "transparent"
                                border.width: 1
                                border.color: Theme.isDark ? "#26FFFFFF" : "#220F172A"

                                MIcon { anchors.centerIn: parent; name: "arrow-right"; size: 12; color: Theme.textSecondary }
                                MouseArea {
                                    id: nextMouse
                                    anchors.fill: parent
                                    enabled: modalRoot.safePage < modalRoot.totalPages - 1
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: { modalRoot.currentPage = Math.min(modalRoot.totalPages - 1, modalRoot.safePage + 1); cardsFlick.contentY = 0 }
                                }
                            }
                        }
                    }
                }
            }

            // 全局拖入导入遮罩
            DropArea {
                id: pluginDropArea
                anchors.fill: parent
                keys: ["text/uri-list"]
                onDropped: (drop) => {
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
                        text: "松手预检并导入插件"
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeLg
                        fontWeight: Theme.weightEmphasis
                    }
                    MText {
                        Layout.alignment: Qt.AlignHCenter
                        text: "支持 .mplugin / .zip 插件包或包含 manifest.json 的目录"
                        color: Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                    }
                }
            }
        }
    }
}
